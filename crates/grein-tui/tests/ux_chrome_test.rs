use std::io;
use std::sync::{Arc, Mutex};

use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
use grein_tui::app::{App, AppAction, AppEvent, FocusedPane};
use grein_tui::engine_port::{
    HydratedSession, HydratedThread, HydratedTurn, SubagentSnapshot, SubagentStatus, ThreadMeta,
    TuiEngineEvent, TuiEnginePort,
};
use grein_tui::layout::{compute_layout, compute_layout_with_chrome, subagent_strip_height};
use grein_tui::runner::{
    apply_engine_event, apply_hydrated_session, draw_frame_mut, run_with_engine_events,
};
use grein_tui::ui::tree::TreeNode;
use ratatui::backend::TestBackend;
use ratatui::layout::Rect;
use ratatui::Terminal;
use tokio::sync::mpsc;

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn render_screen(terminal: &Terminal<TestBackend>) -> String {
    let buf = terminal.backend().buffer();
    let mut screen = String::new();
    for y in 0..buf.area.height {
        for x in 0..buf.area.width {
            screen.push_str(buf[(x, y)].symbol());
        }
        screen.push('\n');
    }
    screen
}

#[test]
fn test_tree_is_context_only_nested_and_scrollable() {
    let mut app = App::new();
    let session = HydratedSession {
        active_thread_id: "t-root".to_string(),
        threads: vec![
            HydratedThread {
                id: "t-root".to_string(),
                title: "Main".to_string(),
                turns: vec![
                    HydratedTurn {
                        id: "u1".to_string(),
                        role: "User".to_string(),
                        content: "How does auth work?".to_string(),
                    },
                    HydratedTurn {
                        id: "a1".to_string(),
                        role: "Assistant".to_string(),
                        content: "### Auth Pipeline\n1. **Token Check**: verifies JWT".to_string(),
                    },
                ],
                custom_name: None,
                agent_provider: None,
                ..HydratedThread::default()
            },
            HydratedThread {
                id: "t-child".to_string(),
                title: "Child Context".to_string(),
                turns: Vec::new(),
                custom_name: None,
                agent_provider: None,
                ..HydratedThread::default()
            },
            HydratedThread {
                id: "t-grandchild".to_string(),
                title: "Grandchild".to_string(),
                turns: Vec::new(),
                custom_name: None,
                agent_provider: None,
                ..HydratedThread::default()
            },
            HydratedThread {
                id: "t-sibling".to_string(),
                title: "Second Child".to_string(),
                turns: Vec::new(),
                custom_name: None,
                agent_provider: None,
                ..HydratedThread::default()
            },
        ],
    };
    apply_hydrated_session(&mut app, &session);
    apply_engine_event(
        &mut app,
        TuiEngineEvent::ThreadMetadataUpdated {
            meta: vec![
                ThreadMeta {
                    thread_id: "t-root".to_string(),
                    parent_thread_id: None,
                    inherited_turn_count: 0,
                    merged: false,
                    kind: grein_core::ThreadKind::Agent,
                    cwd: None,
                    git_branch: None,
                    git_remote: None,
                    git_dirty: 0,
                    custom_name: None,
                    agent_provider: None,
                    workspace_root: None,
                    ..ThreadMeta::default()
                },
                ThreadMeta {
                    thread_id: "t-child".to_string(),
                    parent_thread_id: Some("t-root".to_string()),
                    inherited_turn_count: 2,
                    merged: false,
                    kind: grein_core::ThreadKind::Agent,
                    cwd: None,
                    git_branch: None,
                    git_remote: None,
                    git_dirty: 0,
                    custom_name: None,
                    agent_provider: None,
                    workspace_root: None,
                    ..ThreadMeta::default()
                },
                ThreadMeta {
                    thread_id: "t-grandchild".to_string(),
                    parent_thread_id: Some("t-child".to_string()),
                    inherited_turn_count: 2,
                    merged: false,
                    kind: grein_core::ThreadKind::Agent,
                    cwd: None,
                    git_branch: None,
                    git_remote: None,
                    git_dirty: 0,
                    custom_name: None,
                    agent_provider: None,
                    workspace_root: None,
                    ..ThreadMeta::default()
                },
                ThreadMeta {
                    thread_id: "t-sibling".to_string(),
                    parent_thread_id: Some("t-root".to_string()),
                    inherited_turn_count: 2,
                    merged: false,
                    kind: grein_core::ThreadKind::Agent,
                    cwd: None,
                    git_branch: None,
                    git_remote: None,
                    git_dirty: 0,
                    custom_name: None,
                    agent_provider: None,
                    workspace_root: None,
                    ..ThreadMeta::default()
                },
            ],
        },
    );
    apply_engine_event(
        &mut app,
        TuiEngineEvent::ThreadStatusChanged {
            thread_id: "t-child".to_string(),
            status: "streaming".to_string(),
        },
    );

    // Tree nodes must contain ONLY Thread context entries (zero Anchor nodes)
    assert_eq!(app.thread_store.tree.nodes.len(), 4);
    assert!(app
        .thread_store
        .tree
        .nodes
        .iter()
        .all(|n| matches!(n, TreeNode::Thread(_))));
    assert!(app.thread_store.threads[0].anchors.iter().all(|a| {
        !a.label.contains("User:")
            && !a.label.contains("Agent (agy)")
            && !a.label.contains("Assistant")
    }));

    let mut terminal = Terminal::new(TestBackend::new(120, 28)).unwrap();
    draw_frame_mut(&mut terminal, &mut app).unwrap();
    let screen = render_screen(&terminal);

    // Tree pane has no anchors, no message previews, and shows nested contexts
    assert!(
        !screen.contains("⚓"),
        "Tree must not render ⚓ anchors:\n{screen}"
    );
    assert!(
        !screen.contains("↳ How does auth work?"),
        "Tree must not render user question previews:\n{screen}"
    );
    assert!(
        screen.contains("ᛉ Main"),
        "Expected root context:\n{screen}"
    );
    assert!(
        screen.contains("├─ ● Child Context"),
        "Expected depth-1 box-connected streaming child context:\n{screen}"
    );
    assert!(
        screen.contains("│  └─ Grandchild"),
        "Expected depth-2 box-connected idle grandchild without ᛉ:\n{screen}"
    );
    assert!(
        screen.contains("└─ Second Child"),
        "Expected depth-1 last idle sibling without ᛉ:\n{screen}"
    );
    assert!(
        !screen.contains("ᛉ Grandchild") && !screen.contains("ᛉ Second Child"),
        "Idle sub-branches must omit ᛉ:\n{screen}"
    );

    // User and agent messages remain visible in Transcript
    assert!(screen.contains("How does auth work?"));
    assert!(screen.contains("Auth Pipeline"));
    assert!(screen.contains("verifies JWT"));
}

#[test]
fn test_tree_vertical_scrolling_keeps_selected_context_visible() {
    let mut app = App::new();
    let threads: Vec<HydratedThread> = (0..14)
        .map(|i| HydratedThread {
            id: format!("t-{i}"),
            title: format!("Branch-{i:02}"),
            turns: Vec::new(),
            custom_name: None,
            agent_provider: None,
            ..HydratedThread::default()
        })
        .collect();
    apply_hydrated_session(
        &mut app,
        &HydratedSession {
            active_thread_id: "t-0".to_string(),
            threads,
        },
    );

    // Small height: 10 rows total -> top panes height = 6, inner height = 4
    let mut terminal = Terminal::new(TestBackend::new(100, 10)).unwrap();
    app.set_focus(FocusedPane::Tree);
    for _ in 0..13 {
        app.handle_key_event(key(KeyCode::Down));
    }
    assert_eq!(app.thread_store.tree.selected_index(), Some(13));

    draw_frame_mut(&mut terminal, &mut app).unwrap();
    assert!(
        app.thread_store.tree.scroll_offset > 0,
        "scroll_offset must advance when selection moves below viewport"
    );
    let screen = render_screen(&terminal);
    assert!(
        screen.contains("Branch-13"),
        "Selected bottom branch must be scrolled into view:\n{screen}"
    );
    assert!(
        !screen.contains("Branch-00"),
        "Top branch should have scrolled out of view:\n{screen}"
    );

    // Navigate back up to top
    for _ in 0..13 {
        app.handle_key_event(key(KeyCode::Up));
    }
    draw_frame_mut(&mut terminal, &mut app).unwrap();
    assert_eq!(app.thread_store.tree.scroll_offset, 0);
    let screen_top = render_screen(&terminal);
    assert!(screen_top.contains("Branch-00"));
}

#[test]
fn test_branch_deletion_key_command_and_sole_thread_guard() {
    let mut app = App::new();
    apply_hydrated_session(
        &mut app,
        &HydratedSession {
            active_thread_id: "t-1".to_string(),
            threads: vec![HydratedThread {
                id: "t-1".to_string(),
                title: "Main".to_string(),
                turns: Vec::new(),
                custom_name: None,
                agent_provider: None,
                ..HydratedThread::default()
            }],
        },
    );

    // Sole-thread guard via 'd' in Tree
    app.set_focus(FocusedPane::Tree);
    app.handle_key_event(key(KeyCode::Char('d')));
    assert!(
        app.pending_actions.is_empty(),
        "Sole thread must not emit DeleteThread"
    );
    assert!(app.interaction.status_notice.is_some());
    let mut guard_terminal = Terminal::new(TestBackend::new(120, 24)).unwrap();
    draw_frame_mut(&mut guard_terminal, &mut app).unwrap();
    let guard_screen = render_screen(&guard_terminal);
    assert!(guard_screen.contains("Cannot delete the only context"));

    // Sole-thread guard via /delete in Composer
    app.interaction.status_notice = None;
    app.set_focus(FocusedPane::Composer);
    app.submit_composer_prompt("/:delete");
    assert!(app.pending_actions.is_empty());
    assert!(app.interaction.status_notice.is_some());

    // Add second branch -> 'd'/'x' in Tree opens confirmation modal, 'y' emits DeleteThread, /delete and /close in Composer emit DeleteThread
    apply_engine_event(
        &mut app,
        TuiEngineEvent::ThreadCreated {
            thread: HydratedThread {
                id: "t-2".to_string(),
                title: "Feature".to_string(),
                turns: Vec::new(),
                custom_name: None,
                agent_provider: None,
                ..HydratedThread::default()
            },
        },
    );
    assert_eq!(app.active_thread_id(), "t-2");

    app.set_focus(FocusedPane::Tree);
    app.handle_key_event(key(KeyCode::Char('d')));
    assert!(app.modals.thread_delete().is_some());
    assert!(app.pending_actions.is_empty());
    app.handle_key_event(key(KeyCode::Char('y')));
    assert!(app.modals.thread_delete().is_none());
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::DeleteThread("t-2".to_string()))
    );

    app.handle_key_event(key(KeyCode::Char('x')));
    assert!(app.modals.thread_delete().is_none());
    app.handle_key_event(key(KeyCode::Char('d')));
    assert!(app.modals.thread_delete().is_some());
    app.handle_key_event(key(KeyCode::Esc));
    assert!(app.modals.thread_delete().is_none());
    assert!(app.pending_actions.is_empty());

    app.handle_key_event(key(KeyCode::Char('d')));
    app.handle_key_event(key(KeyCode::Char('y')));
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::DeleteThread("t-2".to_string()))
    );

    app.set_focus(FocusedPane::Composer);
    app.submit_composer_prompt("/:delete");
    assert!(app.modals.thread_delete().is_some());
    assert!(app.pending_actions.is_empty());
    app.handle_key_event(key(KeyCode::Char('y')));
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::DeleteThread("t-2".to_string()))
    );

    app.submit_composer_prompt("/:close");
    assert!(app.modals.thread_delete().is_some());
    assert!(app.pending_actions.is_empty());
    app.handle_key_event(key(KeyCode::Char('y')));
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::DeleteThread("t-2".to_string()))
    );

    app.submit_composer_prompt("/:grein alt-idea");
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::ForkBranch {
            source_thread_id: "t-2".to_string(),
            title: Some("alt-idea".to_string()),
        })
    );

    // Handling ThreadDeleted removes branch state, switches active thread, rebuilds tree
    apply_engine_event(
        &mut app,
        TuiEngineEvent::ThreadDeleted {
            thread_id: "t-2".to_string(),
            next_active_thread_id: "t-1".to_string(),
        },
    );
    assert_eq!(app.thread_store.threads.len(), 1);
    assert_eq!(app.active_thread_id(), "t-1");
    assert_eq!(app.thread_store.tree.nodes.len(), 1);
}

#[tokio::test]
async fn test_engine_port_delete_thread_and_thread_metadata_roundtrip() {
    struct DeleteCapableEngine {
        deleted: Mutex<Vec<String>>,
    }

    #[async_trait::async_trait]
    impl TuiEnginePort for DeleteCapableEngine {
        async fn hydrate_session(&self) -> io::Result<HydratedSession> {
            Ok(HydratedSession {
                active_thread_id: "t-2".to_string(),
                threads: vec![
                    HydratedThread {
                        id: "t-1".to_string(),
                        title: "Main".to_string(),
                        turns: Vec::new(),
                        custom_name: None,
                        agent_provider: None,
                        ..HydratedThread::default()
                    },
                    HydratedThread {
                        id: "t-2".to_string(),
                        title: "Side".to_string(),
                        turns: Vec::new(),
                        custom_name: None,
                        agent_provider: None,
                        ..HydratedThread::default()
                    },
                ],
            })
        }
        async fn send_turn(&self, _thread_id: &str, _prompt: &str) -> io::Result<()> {
            Ok(())
        }
        async fn fork_thread(&self, _thread_id: &str, _anchor_id: &str) -> io::Result<String> {
            Ok("t-3".to_string())
        }
        async fn merge_thread(&self, _source_id: &str, _target_id: &str) -> io::Result<()> {
            Ok(())
        }
        async fn resolve_permission(&self, _request_id: &str, _approved: bool) -> io::Result<()> {
            Ok(())
        }
        async fn subscribe_events(&self) -> io::Result<mpsc::UnboundedReceiver<TuiEngineEvent>> {
            let (_tx, rx) = mpsc::unbounded_channel();
            Ok(rx)
        }
        async fn thread_metadata(&self) -> Result<Vec<ThreadMeta>, String> {
            Ok(vec![
                ThreadMeta {
                    thread_id: "t-1".to_string(),
                    parent_thread_id: None,
                    inherited_turn_count: 0,
                    merged: false,
                    kind: grein_core::ThreadKind::Agent,
                    cwd: None,
                    git_branch: None,
                    git_remote: None,
                    git_dirty: 0,
                    custom_name: None,
                    agent_provider: None,
                    workspace_root: None,
                    ..ThreadMeta::default()
                },
                ThreadMeta {
                    thread_id: "t-2".to_string(),
                    parent_thread_id: Some("t-1".to_string()),
                    inherited_turn_count: 3,
                    merged: false,
                    kind: grein_core::ThreadKind::Agent,
                    cwd: None,
                    git_branch: None,
                    git_remote: None,
                    git_dirty: 0,
                    custom_name: None,
                    agent_provider: None,
                    workspace_root: None,
                    ..ThreadMeta::default()
                },
            ])
        }
        async fn delete_thread(&self, thread_id: &str) -> Result<String, String> {
            self.deleted.lock().unwrap().push(thread_id.to_string());
            Ok("t-1".to_string())
        }
    }

    let engine = Arc::new(DeleteCapableEngine {
        deleted: Mutex::new(Vec::new()),
    });
    let engine_dyn: Arc<dyn TuiEnginePort> = engine.clone();
    let mut terminal = Terminal::new(TestBackend::new(110, 28)).unwrap();
    let app = App::new();

    let (key_tx, key_rx) = mpsc::unbounded_channel();
    let handle = tokio::spawn(async move {
        run_with_engine_events(&mut terminal, app, engine_dyn, key_rx).await?;
        Ok::<_, io::Error>(terminal)
    });

    tokio::time::sleep(std::time::Duration::from_millis(40)).await;
    for ch in "/:delete".chars() {
        key_tx
            .send(Event::Key(KeyEvent::new(
                KeyCode::Char(ch),
                KeyModifiers::NONE,
            )))
            .unwrap();
    }
    key_tx
        .send(Event::Key(KeyEvent::new(
            KeyCode::Enter,
            KeyModifiers::NONE,
        )))
        .unwrap();
    key_tx
        .send(Event::Key(KeyEvent::new(
            KeyCode::Char('y'),
            KeyModifiers::NONE,
        )))
        .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(60)).await;
    key_tx
        .send(Event::Key(KeyEvent::new(
            KeyCode::Char('g'),
            KeyModifiers::CONTROL,
        )))
        .unwrap();
    key_tx
        .send(Event::Key(KeyEvent::new(
            KeyCode::Char('c'),
            KeyModifiers::CONTROL,
        )))
        .unwrap();

    let terminal = handle.await.unwrap().unwrap();
    assert_eq!(engine.deleted.lock().unwrap().as_slice(), &["t-2"]);
    let screen = render_screen(&terminal);
    assert!(screen.contains("Main"));
    assert!(!screen.contains("Side"));
}

#[test]
fn test_fork_banner_renders_in_forked_transcript_only() {
    let mut app = App::new();
    apply_hydrated_session(
        &mut app,
        &HydratedSession {
            active_thread_id: "t-child".to_string(),
            threads: vec![
                HydratedThread {
                    id: "t-root".to_string(),
                    title: "Main Trunk".to_string(),
                    turns: Vec::new(),
                    custom_name: None,
                    agent_provider: None,
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "t-child".to_string(),
                    title: "Bugfix".to_string(),
                    turns: vec![HydratedTurn {
                        id: "u1".to_string(),
                        role: "User".to_string(),
                        content: "branch local question".to_string(),
                    }],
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
                ThreadMeta {
                    thread_id: "t-root".to_string(),
                    parent_thread_id: None,
                    inherited_turn_count: 0,
                    merged: false,
                    kind: grein_core::ThreadKind::Agent,
                    cwd: None,
                    git_branch: None,
                    git_remote: None,
                    git_dirty: 0,
                    custom_name: None,
                    agent_provider: None,
                    workspace_root: None,
                    ..ThreadMeta::default()
                },
                ThreadMeta {
                    thread_id: "t-child".to_string(),
                    parent_thread_id: Some("t-root".to_string()),
                    inherited_turn_count: 4,
                    merged: false,
                    kind: grein_core::ThreadKind::Agent,
                    cwd: None,
                    git_branch: None,
                    git_remote: None,
                    git_dirty: 0,
                    custom_name: None,
                    agent_provider: None,
                    workspace_root: None,
                    ..ThreadMeta::default()
                },
            ],
        },
    );

    let mut terminal = Terminal::new(TestBackend::new(150, 28)).unwrap();
    draw_frame_mut(&mut terminal, &mut app).unwrap();
    let child_screen = render_screen(&terminal);
    assert!(
        child_screen.contains("> ↳ Forked from Main Trunk (4 ancestor turns in LLM context)"),
        "Expected fork banner in forked branch transcript:\n{child_screen}"
    );
    assert!(child_screen.contains("branch local question"));

    app.switch_thread("t-root");
    draw_frame_mut(&mut terminal, &mut app).unwrap();
    let root_screen = render_screen(&terminal);
    assert!(!root_screen.contains("Forked from"));
}

#[test]
fn test_layout_with_chrome_and_subagent_strip_auto_hide_and_overflow() {
    let area = Rect::new(0, 0, 120, 30);
    // Keep legacy compute_layout intact
    let legacy = compute_layout(area);
    assert_eq!(legacy.composer_area.height, 3);

    // Zero subagents -> strip hidden (None)
    assert_eq!(subagent_strip_height(0), 0);
    let hidden = compute_layout_with_chrome(area, 0);
    assert!(hidden.subagent_strip_area.is_none());
    assert_eq!(hidden.status_bar_area, Rect::new(0, 29, 120, 1));
    assert_eq!(hidden.composer_area.y + hidden.composer_area.height, 29);

    // 7 subagents -> capped at 5 + 1 overflow + 2 border = 8 rows
    assert_eq!(subagent_strip_height(7), 8);
    let shown = compute_layout_with_chrome(area, subagent_strip_height(7));
    assert_eq!(shown.subagent_strip_area, Some(Rect::new(0, 21, 120, 8)));
    assert_eq!(shown.status_bar_area, Rect::new(0, 29, 120, 1));
    assert_eq!(shown.composer_area.y + shown.composer_area.height, 21);

    let mut app = App::new();
    app.ui_prefs.chrome_visibility.show_subagents = true;
    apply_hydrated_session(
        &mut app,
        &HydratedSession {
            active_thread_id: "t-1".to_string(),
            threads: vec![
                HydratedThread {
                    id: "t-1".to_string(),
                    title: "Main".to_string(),
                    turns: Vec::new(),
                    custom_name: None,
                    agent_provider: None,
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "t-2".to_string(),
                    title: "Other".to_string(),
                    turns: Vec::new(),
                    custom_name: None,
                    agent_provider: None,
                    ..HydratedThread::default()
                },
            ],
        },
    );

    let mut terminal = Terminal::new(TestBackend::new(120, 32)).unwrap();
    draw_frame_mut(&mut terminal, &mut app).unwrap();
    let empty_screen = render_screen(&terminal);
    assert!(
        !empty_screen.contains("Subagents"),
        "Subagent strip must auto-hide when active thread has 0 subagents"
    );

    for i in 1..=7 {
        let status = match i {
            6 => SubagentStatus::Completed,
            7 => SubagentStatus::Failed,
            _ => SubagentStatus::Running,
        };
        apply_engine_event(
            &mut app,
            TuiEngineEvent::SubagentUpdated {
                thread_id: "t-1".to_string(),
                subagent: SubagentSnapshot {
                    id: format!("sa-{i}"),
                    role: format!("Worker {i}"),
                    agent_type: "research".to_string(),
                    model: Some("gemini-2.5-pro".to_string()),
                    activity: Some(format!("task {i}")),
                    status,
                    started_at_ms: 0,
                    completed_at_ms: None,
                },
            },
        );
    }

    draw_frame_mut(&mut terminal, &mut app).unwrap();
    let populated_screen = render_screen(&terminal);
    assert!(populated_screen.contains("Subagents"));
    assert!(populated_screen.contains("Agent(research: Worker 1)"));
    assert!(populated_screen.contains("gemini-2.5-pro"));
    assert!(populated_screen.contains("task 1"));
    assert!(!populated_screen.contains("Worker 6"));
    assert!(!populated_screen.contains("Worker 7"));
    assert!(!populated_screen.contains("+2 more"));
    assert!(populated_screen.contains("5 active subagents"));
    assert_eq!(app.active_subagent_strip_height(), subagent_strip_height(5));

    // Overflow (+2 more) triggers when more than 5 subagents are Running
    for i in 8..=9 {
        apply_engine_event(
            &mut app,
            TuiEngineEvent::SubagentUpdated {
                thread_id: "t-1".to_string(),
                subagent: SubagentSnapshot {
                    id: format!("sa-{i}"),
                    role: format!("Worker {i}"),
                    agent_type: "research".to_string(),
                    model: Some("gemini-2.5-pro".to_string()),
                    activity: Some(format!("task {i}")),
                    status: SubagentStatus::Running,
                    started_at_ms: 0,
                    completed_at_ms: None,
                },
            },
        );
    }
    draw_frame_mut(&mut terminal, &mut app).unwrap();
    let overflow_screen = render_screen(&terminal);
    assert!(overflow_screen.contains("+2 more"));

    // Switching to t-2 (0 subagents) auto-hides the strip
    app.switch_thread("t-2");
    draw_frame_mut(&mut terminal, &mut app).unwrap();
    let other_screen = render_screen(&terminal);
    assert!(!other_screen.contains("Subagents"));
    assert!(other_screen.contains("0 subagents"));

    // Switching back and marking all remaining subagents terminal auto-hides the strip
    app.switch_thread("t-1");
    for i in (1..=5).chain(8..=9) {
        apply_engine_event(
            &mut app,
            TuiEngineEvent::SubagentUpdated {
                thread_id: "t-1".to_string(),
                subagent: SubagentSnapshot {
                    id: format!("sa-{i}"),
                    role: format!("Worker {i}"),
                    agent_type: "research".to_string(),
                    model: Some("gemini-2.5-pro".to_string()),
                    activity: Some("done".to_string()),
                    status: SubagentStatus::Completed,
                    started_at_ms: 0,
                    completed_at_ms: Some(1_000),
                },
            },
        );
    }
    assert_eq!(app.active_subagent_strip_height(), 0);
    draw_frame_mut(&mut terminal, &mut app).unwrap();
    let terminal_only_screen = render_screen(&terminal);
    assert!(!terminal_only_screen.contains("Subagents"));

    // Removing subagents leaves strip hidden
    for i in 1..=9 {
        apply_engine_event(
            &mut app,
            TuiEngineEvent::SubagentRemoved {
                thread_id: "t-1".to_string(),
                subagent_id: format!("sa-{i}"),
            },
        );
    }
    draw_frame_mut(&mut terminal, &mut app).unwrap();
    let cleared_screen = render_screen(&terminal);
    assert!(!cleared_screen.contains("Subagents"));
}

#[test]
fn test_bottom_status_bar_minimal_composer_and_live_activity() {
    let mut app = App::new();
    app.ui_prefs.chrome_visibility.show_subagents = true;
    apply_hydrated_session(
        &mut app,
        &HydratedSession {
            active_thread_id: "t-1".to_string(),
            threads: vec![HydratedThread {
                id: "t-1".to_string(),
                title: "Main".to_string(),
                turns: Vec::new(),
                custom_name: None,
                agent_provider: None,
                ..HydratedThread::default()
            }],
        },
    );
    apply_engine_event(
        &mut app,
        TuiEngineEvent::AgentMetaUpdated {
            thread_id: "t-1".to_string(),
            model: Some("claude-sonnet".to_string()),
            mode: Some("code".to_string()),
            effort: None,
        },
    );

    let mut terminal = Terminal::new(TestBackend::new(120, 26)).unwrap();
    draw_frame_mut(&mut terminal, &mut app).unwrap();
    let idle_screen = render_screen(&terminal);
    assert!(!idle_screen.contains("Enter: Send"));
    assert!(!idle_screen.contains("!cmd: Shell"));
    assert!(idle_screen.contains("WRITE · AGENT"));
    assert!(idle_screen.contains("Ctrl+G manage · /:help"));
    assert!(idle_screen.contains("code · claude-sonnet"));
    assert!(idle_screen.contains("0 subagents"));

    // ThoughtChunk shows thinking and Esc cancel
    apply_engine_event(
        &mut app,
        TuiEngineEvent::ThoughtChunk {
            thread_id: "t-1".to_string(),
            content: "analyzing diff".to_string(),
        },
    );
    app.handle_event(AppEvent::Tick);
    assert_eq!(app.tick_count, 1);
    draw_frame_mut(&mut terminal, &mut app).unwrap();
    let thinking_screen = render_screen(&terminal);
    assert!(thinking_screen.contains("Esc cancel · Ctrl+G manage"));
    assert!(thinking_screen.contains("thinking"));

    // ToolActivityUpdated sets tool name, clearing restores streaming
    apply_engine_event(
        &mut app,
        TuiEngineEvent::ToolActivityUpdated {
            thread_id: "t-1".to_string(),
            tool_name: Some("read_file".to_string()),
        },
    );
    draw_frame_mut(&mut terminal, &mut app).unwrap();
    let tool_screen = render_screen(&terminal);
    assert!(tool_screen.contains("read_file"));

    apply_engine_event(
        &mut app,
        TuiEngineEvent::ToolActivityUpdated {
            thread_id: "t-1".to_string(),
            tool_name: None,
        },
    );
    draw_frame_mut(&mut terminal, &mut app).unwrap();
    let after_tool_activity_screen = render_screen(&terminal);
    assert!(after_tool_activity_screen.contains("waiting"));

    apply_engine_event(
        &mut app,
        TuiEngineEvent::ToolInvoked {
            thread_id: "t-1".to_string(),
            tool_name: "grep_search".to_string(),
            tool_call_id: None,
            summary: None,
            started_at_ms: None,
        },
    );
    draw_frame_mut(&mut terminal, &mut app).unwrap();
    assert!(render_screen(&terminal).contains("grep_search"));

    apply_engine_event(
        &mut app,
        TuiEngineEvent::ToolResult {
            thread_id: "t-1".to_string(),
            tool_name: "grep_search".to_string(),
            output: "ok".to_string(),
            tool_call_id: None,
            is_error: false,
            completed_at_ms: None,
        },
    );
    draw_frame_mut(&mut terminal, &mut app).unwrap();
    let streaming_screen = render_screen(&terminal);
    assert!(streaming_screen.contains("waiting"));

    apply_engine_event(
        &mut app,
        TuiEngineEvent::TurnCompleted {
            thread_id: "t-1".to_string(),
            billed_tokens: None,
        },
    );
    draw_frame_mut(&mut terminal, &mut app).unwrap();
    let done_screen = render_screen(&terminal);
    assert!(done_screen.contains("Ctrl+G manage · /:help"));
    assert!(done_screen.contains("idle"));
}

#[test]
fn test_help_modal_triggers_rendering_and_dismissal() {
    let mut app = App::new();

    // '?' in Composer types '?' normally instead of hijacking Composer; '?' opens Help in MANAGE
    app.set_focus(FocusedPane::Composer);
    app.handle_key_event(key(KeyCode::Char('?')));
    assert!(!app.is_help_active());
    assert_eq!(app.composer_input(), "?");
    app.composer.input_buffer.clear();
    app.composer.cursor_position = 0;

    // Submit /? in Composer -> opens modal
    app.submit_composer_prompt("/:? ");
    assert!(app.is_help_active());

    // Render modal and check 2-mode keybind contents
    let mut terminal = Terminal::new(TestBackend::new(110, 30)).unwrap();
    draw_frame_mut(&mut terminal, &mut app).unwrap();
    let modal_screen = render_screen(&terminal);
    assert!(modal_screen.contains("WRITE Mode"));
    assert!(modal_screen.contains("MANAGE Mode"));
    assert!(modal_screen.contains("/:fork"));
    assert!(modal_screen.contains("/:join"));
    assert!(modal_screen.contains("/:theme"));
    assert!(modal_screen.contains("/:bind"));
    assert!(modal_screen.contains("!cmd"));
    assert!(modal_screen.contains("Tab"));
    assert!(modal_screen.contains("Ctrl+C"));

    // Dismiss with Esc without quitting or changing focus
    app.handle_key_event(key(KeyCode::Esc));
    assert!(!app.is_help_active());
    assert!(!app.should_quit());
    assert_eq!(app.focused_pane(), FocusedPane::Composer);

    // Mid-sentence '?' in non-empty Composer inserts '?' normally
    app.handle_key_event(key(KeyCode::Char('w')));
    app.handle_key_event(key(KeyCode::Char('h')));
    app.handle_key_event(key(KeyCode::Char('y')));
    app.handle_key_event(key(KeyCode::Char('?')));
    assert!(!app.is_help_active());
    assert_eq!(app.composer_input(), "why?");
    app.composer.input_buffer.clear();
    app.composer.cursor_position = 0;

    // Submit /? and /help in Composer -> opens modal; dismiss with q, ? (bare Enter stays open)
    app.submit_composer_prompt("/:? ");
    assert!(app.is_help_active());
    app.handle_key_event(key(KeyCode::Enter));
    assert!(app.is_help_active());
    app.handle_key_event(key(KeyCode::Char('q')));
    assert!(!app.is_help_active());
    assert!(!app.should_quit());

    app.submit_composer_prompt("/:help");
    assert!(app.is_help_active());
    app.handle_key_event(key(KeyCode::Char('?')));
    assert!(!app.is_help_active());
    assert_eq!(app.composer_input(), "");

    // In MANAGE (Tree): '?' opens Help modal, '/' opens Forward Search
    app.set_focus(FocusedPane::Tree);
    app.handle_key_event(key(KeyCode::Char('/')));
    assert!(!app.is_help_active());
    assert!(app.interaction.transcript_search.editing);
    assert_eq!(
        app.interaction.transcript_search.direction,
        grein_tui::search::SearchDirection::Forward
    );
    app.handle_key_event(key(KeyCode::Esc));
    assert!(!app.interaction.transcript_search.is_visible());

    app.handle_key_event(key(KeyCode::Char('?')));
    assert!(app.is_help_active());
    app.handle_key_event(key(KeyCode::Enter));
    assert!(app.is_help_active());
    app.handle_key_event(key(KeyCode::Esc));
    assert!(!app.is_help_active());
    assert_eq!(app.focused_pane(), FocusedPane::Tree);

    app.handle_key_event(key(KeyCode::F(1)));
    assert!(
        !app.is_help_active(),
        "F1 is unbound; '?' is single Help key"
    );
    assert_eq!(app.focused_pane(), FocusedPane::Tree);
}

#[test]
fn test_live_branch_preview_and_rune_lore() {
    let mut app = App::new();
    apply_hydrated_session(
        &mut app,
        &HydratedSession {
            active_thread_id: "t-main".to_string(),
            threads: vec![
                HydratedThread {
                    id: "t-main".to_string(),
                    title: "Main".to_string(),
                    turns: vec![HydratedTurn {
                        id: "u1".to_string(),
                        role: "User".to_string(),
                        content: "main branch prompt".to_string(),
                    }],
                    custom_name: None,
                    agent_provider: None,
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "t-alt".to_string(),
                    title: "Feature Alt".to_string(),
                    turns: vec![HydratedTurn {
                        id: "u2".to_string(),
                        role: "User".to_string(),
                        content: "feature preview prompt".to_string(),
                    }],
                    custom_name: None,
                    agent_provider: None,
                    ..HydratedThread::default()
                },
            ],
        },
    );
    app.composer.input_buffer = "keep-my-draft".to_string();
    app.composer.cursor_position = app.composer.input_buffer.len();

    let mut terminal = Terminal::new(TestBackend::new(120, 26)).unwrap();
    draw_frame_mut(&mut terminal, &mut app).unwrap();
    let initial_screen = render_screen(&terminal);
    assert!(
        initial_screen.contains("ᛇ Grein"),
        "Expected 'ᛇ Grein' left panel title:\n{initial_screen}"
    );
    assert!(initial_screen.contains("ᛉ Main"));
    assert!(initial_screen.contains("❯ main branch prompt"));
    assert!(!initial_screen.contains("(Preview)"));

    // Focus left panel and move selection to Feature Alt -> live preview without switching
    app.set_focus(FocusedPane::Tree);
    app.handle_key_event(key(KeyCode::Down));
    assert_eq!(app.active_thread_id(), "t-main");
    assert_eq!(app.composer_input(), "keep-my-draft");

    draw_frame_mut(&mut terminal, &mut app).unwrap();
    let preview_screen = render_screen(&terminal);
    assert!(
        preview_screen.contains("✦ Feature Alt (Preview)"),
        "Expected preview title in agent pane:\n{preview_screen}"
    );
    assert!(
        preview_screen.contains("❯ feature preview prompt"),
        "Expected previewed branch prompt in Transcript:\n{preview_screen}"
    );

    // Enter commits the branch swap, restores non-preview agent title, and focuses Composer
    app.handle_key_event(key(KeyCode::Enter));
    assert_eq!(app.active_thread_id(), "t-alt");
    assert_eq!(app.focused_pane(), FocusedPane::Composer);

    draw_frame_mut(&mut terminal, &mut app).unwrap();
    let swapped_screen = render_screen(&terminal);
    assert!(!swapped_screen.contains("(Preview)"));
    assert!(swapped_screen.contains("✦ "));
    assert!(swapped_screen.contains("❯ feature preview prompt"));
}

#[test]
fn test_multi_root_three_level_connectors_and_joined_badge_rendering() {
    let mut app = App::new();
    apply_hydrated_session(
        &mut app,
        &HydratedSession {
            active_thread_id: "r1".to_string(),
            threads: vec![
                HydratedThread {
                    id: "r1".to_string(),
                    title: "Main".to_string(),
                    turns: Vec::new(),
                    custom_name: None,
                    agent_provider: None,
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "b1".to_string(),
                    title: "Branch A".to_string(),
                    turns: Vec::new(),
                    custom_name: None,
                    agent_provider: None,
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "b2".to_string(),
                    title: "Branch B".to_string(),
                    turns: Vec::new(),
                    custom_name: None,
                    agent_provider: None,
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "g1".to_string(),
                    title: "Grandchild".to_string(),
                    turns: Vec::new(),
                    custom_name: None,
                    agent_provider: None,
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "gg1".to_string(),
                    title: "Great-Grand".to_string(),
                    turns: Vec::new(),
                    custom_name: None,
                    agent_provider: None,
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "r2".to_string(),
                    title: "Root 2".to_string(),
                    turns: Vec::new(),
                    custom_name: None,
                    agent_provider: None,
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "r2c".to_string(),
                    title: "Root2 Child".to_string(),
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
                ThreadMeta {
                    thread_id: "r1".to_string(),
                    parent_thread_id: None,
                    inherited_turn_count: 0,
                    merged: false,
                    kind: grein_core::ThreadKind::Agent,
                    cwd: None,
                    git_branch: None,
                    git_remote: None,
                    git_dirty: 0,
                    custom_name: None,
                    agent_provider: None,
                    workspace_root: None,
                    ..ThreadMeta::default()
                },
                ThreadMeta {
                    thread_id: "b1".to_string(),
                    parent_thread_id: Some("r1".to_string()),
                    inherited_turn_count: 0,
                    merged: true,
                    kind: grein_core::ThreadKind::Agent,
                    cwd: None,
                    git_branch: None,
                    git_remote: None,
                    git_dirty: 0,
                    custom_name: None,
                    agent_provider: None,
                    workspace_root: None,
                    ..ThreadMeta::default()
                },
                ThreadMeta {
                    thread_id: "b2".to_string(),
                    parent_thread_id: Some("r1".to_string()),
                    inherited_turn_count: 0,
                    merged: false,
                    kind: grein_core::ThreadKind::Agent,
                    cwd: None,
                    git_branch: None,
                    git_remote: None,
                    git_dirty: 0,
                    custom_name: None,
                    agent_provider: None,
                    workspace_root: None,
                    ..ThreadMeta::default()
                },
                ThreadMeta {
                    thread_id: "g1".to_string(),
                    parent_thread_id: Some("b2".to_string()),
                    inherited_turn_count: 0,
                    merged: false,
                    kind: grein_core::ThreadKind::Agent,
                    cwd: None,
                    git_branch: None,
                    git_remote: None,
                    git_dirty: 0,
                    custom_name: None,
                    agent_provider: None,
                    workspace_root: None,
                    ..ThreadMeta::default()
                },
                ThreadMeta {
                    thread_id: "gg1".to_string(),
                    parent_thread_id: Some("g1".to_string()),
                    inherited_turn_count: 0,
                    merged: true,
                    kind: grein_core::ThreadKind::Agent,
                    cwd: None,
                    git_branch: None,
                    git_remote: None,
                    git_dirty: 0,
                    custom_name: None,
                    agent_provider: None,
                    workspace_root: None,
                    ..ThreadMeta::default()
                },
                ThreadMeta {
                    thread_id: "r2".to_string(),
                    parent_thread_id: None,
                    inherited_turn_count: 0,
                    merged: false,
                    kind: grein_core::ThreadKind::Agent,
                    cwd: None,
                    git_branch: None,
                    git_remote: None,
                    git_dirty: 0,
                    custom_name: None,
                    agent_provider: None,
                    workspace_root: None,
                    ..ThreadMeta::default()
                },
                ThreadMeta {
                    thread_id: "r2c".to_string(),
                    parent_thread_id: Some("r2".to_string()),
                    inherited_turn_count: 0,
                    merged: false,
                    kind: grein_core::ThreadKind::Agent,
                    cwd: None,
                    git_branch: None,
                    git_remote: None,
                    git_dirty: 0,
                    custom_name: None,
                    agent_provider: None,
                    workspace_root: None,
                    ..ThreadMeta::default()
                },
            ],
        },
    );

    assert_eq!(app.thread_store.tree.prefix_for("r1"), "");
    assert_eq!(app.thread_store.tree.prefix_for("b1"), "├─ ");
    assert_eq!(app.thread_store.tree.prefix_for("b2"), "└─ ");
    assert_eq!(app.thread_store.tree.prefix_for("g1"), "   └─ ");
    assert_eq!(app.thread_store.tree.prefix_for("gg1"), "      └─ ");
    assert_eq!(app.thread_store.tree.prefix_for("r2"), "");
    assert_eq!(app.thread_store.tree.prefix_for("r2c"), "└─ ");

    let mut terminal = Terminal::new(TestBackend::new(130, 28)).unwrap();
    draw_frame_mut(&mut terminal, &mut app).unwrap();
    let screen = render_screen(&terminal);

    assert!(screen.contains("ᛉ Main"), "{screen}");
    assert!(screen.contains("├─ Branch A [joined]"), "{screen}");
    assert!(screen.contains("└─ Branch B"), "{screen}");
    assert!(screen.contains("   └─ Grandchild"), "{screen}");
    assert!(screen.contains("      └─ Great-Grand [joined]"), "{screen}");
    assert!(screen.contains("ᛉ Root 2"), "{screen}");
    assert!(screen.contains("└─ Root2 Child"), "{screen}");
    assert!(
        !screen.contains("ᛉ Branch")
            && !screen.contains("ᛉ Grandchild")
            && !screen.contains("ᛉ Great-Grand")
            && !screen.contains("ᛉ Root2 Child"),
        "Idle sub-branches must omit ᛉ:\n{screen}"
    );

    // Verify [joined] badge uses theme.muted styling
    let palette =
        grein_tui::theme::ThemePalette::from_preset(grein_tui::theme::ThemePreset::TokyoNight);
    let buf = terminal.backend().buffer();
    let mut found_muted_joined = false;
    for y in 0..buf.area.height {
        let mut row = String::new();
        for x in 0..buf.area.width {
            row.push_str(buf[(x, y)].symbol());
        }
        if let Some(byte_idx) = row.find("[joined]") {
            let col_idx = row[..byte_idx].chars().count() as u16;
            assert_eq!(buf[(col_idx, y)].fg, palette.muted);
            found_muted_joined = true;
            break;
        }
    }
    assert!(
        found_muted_joined,
        "Expected [joined] styled with theme.muted"
    );

    // Fallback when tree.nodes is empty still computes box connectors on the fly
    app.thread_store.tree.nodes.clear();
    app.thread_store.tree.prefixes.clear();
    draw_frame_mut(&mut terminal, &mut app).unwrap();
    let fallback_screen = render_screen(&terminal);
    assert!(
        fallback_screen.contains("├─ Branch A [joined]"),
        "{fallback_screen}"
    );
    assert!(
        fallback_screen.contains("      └─ Great-Grand [joined]"),
        "{fallback_screen}"
    );
    assert!(!fallback_screen.contains("ᛉ Branch"), "{fallback_screen}");
}

#[test]
fn test_root_create_rename_and_global_alt_n_alt_r_f2_shortcuts() {
    let mut app = App::new();
    apply_hydrated_session(
        &mut app,
        &HydratedSession {
            active_thread_id: "t-main".to_string(),
            threads: vec![
                HydratedThread {
                    id: "t-main".to_string(),
                    title: "Main".to_string(),
                    turns: Vec::new(),
                    custom_name: None,
                    agent_provider: None,
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "t-child".to_string(),
                    title: "Side Work".to_string(),
                    turns: Vec::new(),
                    custom_name: None,
                    agent_provider: None,
                    ..HydratedThread::default()
                },
            ],
        },
    );

    // /root and /new in Composer
    app.set_focus(FocusedPane::Composer);
    app.submit_composer_prompt("/:root Fresh Trunk");
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::CreateRoot {
            title: Some("Fresh Trunk".to_string()),
            cwd: None,
        })
    );
    app.submit_composer_prompt("/:new");
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::CreateRoot {
            title: None,
            cwd: None,
        })
    );

    // 'a' in Tree emits CreateRoot { title: None, cwd: None }
    app.set_focus(FocusedPane::Tree);
    app.handle_key_event(key(KeyCode::Char('a')));
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::CreateRoot {
            title: None,
            cwd: None,
        })
    );

    // Alt+N / Alt+R / F2 are unbound in WRITE mode (no hijacks while composing)
    app.set_focus(FocusedPane::Composer);
    assert!(!app.handle_key_event(KeyEvent::new(KeyCode::Char('n'), KeyModifiers::ALT)));
    assert!(!app.handle_key_event(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::ALT)));
    assert!(!app.handle_key_event(key(KeyCode::F(2))));
    assert!(app.pending_actions.is_empty());

    // Alt+1..9 no longer hijack Composer; Ctrl+G 1..9 jumps roots cleanly without mutating Composer
    for digit in '1'..='9' {
        assert!(!app.handle_key_event(KeyEvent::new(KeyCode::Char(digit), KeyModifiers::ALT)));
    }
    assert!(app.handle_key_event(KeyEvent::new(KeyCode::Char('g'), KeyModifiers::CONTROL)));
    assert!(app.handle_key_event(key(KeyCode::Char('1'))));
    assert_eq!(app.active_thread_id(), "t-main");
    assert_eq!(app.composer_input(), "");

    // Empty /rename sets usage status_notice without emitting RenameThread
    app.submit_composer_prompt("/:rename   ");
    assert!(app.pending_actions.is_empty());
    assert_eq!(
        app.interaction.status_notice.as_deref(),
        Some("Usage: /rename <new title>")
    );

    // 'r' in Tree on unselected child opens inline rename_prompt targeting t-child (starts empty when custom_name is None)
    app.set_focus(FocusedPane::Tree);
    app.thread_store.tree.select_index(1);
    app.handle_key_event(key(KeyCode::Char('r')));
    assert_eq!(app.focused_pane(), FocusedPane::Tree);
    let rename = app
        .interaction
        .rename_prompt
        .as_ref()
        .expect("inline rename prompt");
    assert_eq!(rename.thread_id, "t-child");
    assert_eq!(rename.buffer, "");

    // Type new custom name, press Enter -> RenameThread for t-child while staying in MANAGE
    for ch in "Auth Branch".chars() {
        app.handle_key_event(key(KeyCode::Char(ch)));
    }
    app.handle_key_event(key(KeyCode::Enter));
    assert!(app.interaction.rename_prompt.is_none());
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::RenameThread {
            thread_id: "t-child".to_string(),
            title: "Auth Branch".to_string(),
        })
    );

    // '/rename' command in Composer still renames active_thread_id (t-main)
    app.set_focus(FocusedPane::Composer);
    app.submit_composer_prompt("/:rename Main Renamed");
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::RenameThread {
            thread_id: "t-main".to_string(),
            title: "Main Renamed".to_string(),
        })
    );
}

#[test]
fn test_join_merge_commands_hotkey_event_and_help_modal() {
    let mut app = App::new();
    apply_hydrated_session(
        &mut app,
        &HydratedSession {
            active_thread_id: "t-child".to_string(),
            threads: vec![
                HydratedThread {
                    id: "t-root".to_string(),
                    title: "Main".to_string(),
                    turns: Vec::new(),
                    custom_name: None,
                    agent_provider: None,
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "t-child".to_string(),
                    title: "Auth Fix".to_string(),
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
                ThreadMeta {
                    thread_id: "t-root".to_string(),
                    parent_thread_id: None,
                    inherited_turn_count: 0,
                    merged: false,
                    kind: grein_core::ThreadKind::Agent,
                    cwd: None,
                    git_branch: None,
                    git_remote: None,
                    git_dirty: 0,
                    custom_name: None,
                    agent_provider: None,
                    workspace_root: None,
                    ..ThreadMeta::default()
                },
                ThreadMeta {
                    thread_id: "t-child".to_string(),
                    parent_thread_id: Some("t-root".to_string()),
                    inherited_turn_count: 1,
                    merged: false,
                    kind: grein_core::ThreadKind::Agent,
                    cwd: None,
                    git_branch: None,
                    git_remote: None,
                    git_dirty: 0,
                    custom_name: None,
                    agent_provider: None,
                    workspace_root: None,
                    ..ThreadMeta::default()
                },
            ],
        },
    );

    // /join with summary and /merge without summary on child thread
    app.set_focus(FocusedPane::Composer);
    app.submit_composer_prompt("/:join JWT check works");
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::MergeBranch {
            source_thread_id: "t-child".to_string(),
            target_thread_id: "t-root".to_string(),
            summary: Some("JWT check works".to_string()),
        })
    );
    app.submit_composer_prompt("/:merge");
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::MergeBranch {
            source_thread_id: "t-child".to_string(),
            target_thread_id: "t-root".to_string(),
            summary: None,
        })
    );

    // Unbound 'b' in Tree is a no-op; :join in palette on child -> target t-root; on root -> notice
    app.set_focus(FocusedPane::Tree);
    app.thread_store.tree.select_index(1);
    app.handle_key_event(key(KeyCode::Char('b')));
    assert!(app.pending_actions.is_empty());
    app.open_command_palette("join");
    app.handle_key_event(key(KeyCode::Enter));
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::MergeBranch {
            source_thread_id: "t-child".to_string(),
            target_thread_id: "t-root".to_string(),
            summary: None,
        })
    );
    app.thread_store.tree.select_index(0);
    app.open_command_palette("join");
    app.handle_key_event(key(KeyCode::Enter));
    assert!(app.pending_actions.is_empty());
    assert_eq!(
        app.interaction.status_notice.as_deref(),
        Some("Cannot join a root context (no parent branch)")
    );

    // ThreadMerged marks .merged = true, appends "> ↳ Joined from ..." into target transcript, sets status_notice
    apply_engine_event(
        &mut app,
        TuiEngineEvent::ThreadMerged {
            thread_id: "t-child".to_string(),
            target_thread_id: "t-root".to_string(),
            summary: "JWT check works".to_string(),
            source_title: None,
            git_branch: None,
            diff_stats: None,
        },
    );
    assert!(app
        .thread_store
        .thread_meta
        .get("t-child")
        .is_some_and(|m| m.merged));
    assert!(app
        .thread_store
        .thread_transcripts
        .get("t-root")
        .is_some_and(|md| md.contains("> ↳ Joined from Auth Fix: JWT check works")));
    assert!(app
        .interaction
        .status_notice
        .as_deref()
        .is_some_and(|n| n.contains("Joined") && n.contains("Auth Fix")));

    // Root ThreadMerged sets status_notice without modifying target transcript
    apply_engine_event(
        &mut app,
        TuiEngineEvent::ThreadMerged {
            thread_id: "t-root".to_string(),
            target_thread_id: String::new(),
            summary: "Promoted summary".to_string(),
            source_title: None,
            git_branch: None,
            diff_stats: None,
        },
    );
    assert!(app
        .thread_store
        .thread_meta
        .get("t-root")
        .is_some_and(|m| m.merged));
    assert!(app
        .interaction
        .status_notice
        .as_deref()
        .is_some_and(|n| n.contains("Shared Context")));

    // Help modal renders new 2-mode structure and commands cleanly without clipping
    app.modals.active = Some(grein_tui::app::OverlayModal::Help(Default::default()));
    let mut terminal = Terminal::new(TestBackend::new(110, 30)).unwrap();
    draw_frame_mut(&mut terminal, &mut app).unwrap();
    let help_screen = render_screen(&terminal);
    assert!(help_screen.contains("WRITE Mode"), "{help_screen}");
    assert!(help_screen.contains("MANAGE Mode"), "{help_screen}");
    assert!(help_screen.contains("/:root"), "{help_screen}");
    assert!(help_screen.contains("/:fork"), "{help_screen}");
    assert!(help_screen.contains("/:join"), "{help_screen}");
    assert!(help_screen.contains("/:term"), "{help_screen}");
    assert!(help_screen.contains("/:theme"), "{help_screen}");
    assert!(help_screen.contains("/:bind"), "{help_screen}");
    assert!(
        help_screen.contains("Esc, q, or ? to close"),
        "{help_screen}"
    );

    // Also fits cleanly on a standard 80x24 terminal with pinned footer
    let mut small_term = Terminal::new(TestBackend::new(80, 24)).unwrap();
    draw_frame_mut(&mut small_term, &mut app).unwrap();
    let small_help = render_screen(&small_term);
    assert!(
        small_help.contains("Esc/q/? Close") || small_help.contains("Esc, q, or ? to close"),
        "{small_help}"
    );

    // Non-idle error sub-branch retains ✗ glyph with tree connector
    if app.is_help_active() {
        app.modals.active = None;
    }
    apply_engine_event(
        &mut app,
        TuiEngineEvent::ThreadStatusChanged {
            thread_id: "t-child".to_string(),
            status: "error".to_string(),
        },
    );
    draw_frame_mut(&mut terminal, &mut app).unwrap();
    let err_screen = render_screen(&terminal);
    assert!(
        err_screen.contains("└─ ✗ Auth Fix [joined]"),
        "{err_screen}"
    );
}
