use std::collections::HashMap;
use std::io;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
use grein_core::ThreadKind;
use grein_tui::engine_port::{
    AgentProviderInfo, AgentSessionListResult, AgentSessionSummary, HydratedSession,
    HydratedThread, SubagentSnapshot, SubagentStatus, SubagentTranscriptEntry,
    SubagentTranscriptEntryKind, SubagentTranscriptSnapshot, ThreadMeta, TuiEngineEvent,
    TuiEnginePort,
};
use grein_tui::render::render_app;
use grein_tui::runner::{
    apply_engine_event, apply_hydrated_session, draw_frame_mut, rebuild_tree_nodes,
    run_with_engine_events_exit,
};
use grein_tui::split::SlotId;
use grein_tui::ui::tree::TreeNode;
use grein_tui::{handle_key_event, App, FocusedPane, TuiExitReason};
use ratatui::backend::TestBackend;
use ratatui::Terminal;
use tokio::sync::{mpsc, Notify};
use tokio::time::timeout;

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn ctrl(ch: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(ch), KeyModifiers::CONTROL)
}

fn send_text(tx: &mpsc::UnboundedSender<Event>, text: &str) {
    for ch in text.chars() {
        let _ = tx.send(Event::Key(key(KeyCode::Char(ch))));
    }
}

fn make_meta(id: &str, parent: Option<&str>, provider: Option<&str>) -> ThreadMeta {
    ThreadMeta {
        thread_id: id.to_string(),
        parent_thread_id: parent.map(str::to_string),
        kind: ThreadKind::Agent,
        agent_provider: provider.map(str::to_string),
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
        activity: Some(format!("step {id}")),
        status,
        started_at_ms,
        completed_at_ms: None,
    }
}

fn render_app_to_string(app: &App, width: u16, height: u16) -> String {
    let mut term = Terminal::new(TestBackend::new(width, height)).expect("terminal");
    term.draw(|f| render_app(f, app)).expect("render_app");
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

fn build_app_with_roots() -> App {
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
                    agent_provider: Some("agy".to_string()),
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "c1".to_string(),
                    title: "Child One".to_string(),
                    turns: Vec::new(),
                    custom_name: None,
                    agent_provider: Some("agy".to_string()),
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "r2".to_string(),
                    title: "Root Two".to_string(),
                    turns: Vec::new(),
                    custom_name: None,
                    agent_provider: Some("agy".to_string()),
                    ..HydratedThread::default()
                },
            ],
        },
    );
    apply_engine_event(
        &mut app,
        TuiEngineEvent::ThreadMetadataUpdated {
            meta: vec![
                make_meta("r1", None, Some("agy")),
                make_meta("c1", Some("r1"), Some("agy")),
                make_meta("r2", None, Some("agy")),
            ],
        },
    );
    rebuild_tree_nodes(&mut app);
    app
}

#[derive(Default)]
struct MockEngineState {
    event_tx: Option<mpsc::UnboundedSender<TuiEngineEvent>>,
    reset_calls: Vec<String>,
    provider_switches: Vec<(String, String)>,
    resumed_calls: Vec<(String, String)>,
    action_notify: Arc<Notify>,
}

struct MockInspectorEngine {
    state: Mutex<MockEngineState>,
}

impl MockInspectorEngine {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(MockEngineState {
                action_notify: Arc::new(Notify::new()),
                ..MockEngineState::default()
            }),
        })
    }

    fn emit(&self, event: TuiEngineEvent) {
        if let Some(tx) = self.state.lock().unwrap().event_tx.as_ref() {
            let _ = tx.send(event);
        }
    }
}

#[async_trait::async_trait]
impl TuiEnginePort for MockInspectorEngine {
    async fn hydrate_session(&self) -> io::Result<HydratedSession> {
        Ok(HydratedSession {
            active_thread_id: "r1".to_string(),
            threads: vec![
                HydratedThread {
                    id: "r1".to_string(),
                    title: "Root One".to_string(),
                    turns: Vec::new(),
                    custom_name: None,
                    agent_provider: Some("agy".to_string()),
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "r2".to_string(),
                    title: "Root Two".to_string(),
                    turns: Vec::new(),
                    custom_name: None,
                    agent_provider: Some("agy".to_string()),
                    ..HydratedThread::default()
                },
            ],
        })
    }

    async fn thread_metadata(&self) -> Result<Vec<ThreadMeta>, String> {
        Ok(vec![
            make_meta("r1", None, Some("agy")),
            make_meta("r2", None, Some("agy")),
        ])
    }

    async fn send_turn(&self, _thread_id: &str, _prompt: &str) -> io::Result<()> {
        Ok(())
    }

    async fn fork_thread(&self, _thread_id: &str, _anchor_id: &str) -> io::Result<String> {
        Ok("forked".to_string())
    }

    async fn merge_thread(&self, _source_id: &str, _target_id: &str) -> io::Result<()> {
        Ok(())
    }

    async fn resolve_permission(&self, _request_id: &str, _approved: bool) -> io::Result<()> {
        Ok(())
    }

    async fn subscribe_events(&self) -> io::Result<mpsc::UnboundedReceiver<TuiEngineEvent>> {
        let (tx, rx) = mpsc::unbounded_channel();
        self.state.lock().unwrap().event_tx = Some(tx);
        Ok(rx)
    }

    async fn reset_thread_session(&self, thread_id: &str) -> io::Result<()> {
        let mut guard = self.state.lock().unwrap();
        guard.reset_calls.push(thread_id.to_string());
        guard.action_notify.notify_waiters();
        Ok(())
    }

    async fn list_agent_providers(&self) -> io::Result<Vec<AgentProviderInfo>> {
        Ok(vec![
            AgentProviderInfo {
                id: "agy".to_string(),
                plugin_id: "agent.agy".to_string(),
                display_name: "Antigravity".to_string(),
                kind: "agy".to_string(),
                available: true,
                executable: Some("/usr/bin/agy".to_string()),
                is_default: true,
                install_hint: None,
            },
            AgentProviderInfo {
                id: "claude".to_string(),
                plugin_id: "agent.claude".to_string(),
                display_name: "Claude Code".to_string(),
                kind: "claude".to_string(),
                available: true,
                executable: Some("/usr/bin/claude-agent-acp".to_string()),
                is_default: false,
                install_hint: None,
            },
        ])
    }

    async fn switch_thread_provider(&self, thread_id: &str, provider: &str) -> io::Result<String> {
        let mut guard = self.state.lock().unwrap();
        guard
            .provider_switches
            .push((thread_id.to_string(), provider.to_string()));
        guard.action_notify.notify_waiters();
        Ok(provider.to_string())
    }

    async fn list_agent_sessions(
        &self,
        _thread_id: &str,
        _cwd: Option<&str>,
    ) -> io::Result<AgentSessionListResult> {
        Ok(AgentSessionListResult {
            supported: true,
            provider_id: Some("agy".to_string()),
            sessions: vec![AgentSessionSummary {
                session_id: "sess-resumed-1".to_string(),
                cwd: Some("/tmp/work".to_string()),
                title: Some("Resumed Session".to_string()),
                updated_at: Some("2026-12-15T12:00:00Z".to_string()),
            }],
        })
    }

    async fn resume_agent_session(
        &self,
        thread_id: &str,
        session_id: &str,
        _cwd: Option<&str>,
        _title: Option<&str>,
    ) -> io::Result<HydratedThread> {
        let mut guard = self.state.lock().unwrap();
        guard
            .resumed_calls
            .push((thread_id.to_string(), session_id.to_string()));
        guard.action_notify.notify_waiters();
        Ok(HydratedThread {
            id: thread_id.to_string(),
            title: "Resumed Session".to_string(),
            custom_name: None,
            agent_provider: Some("agy".to_string()),
            turns: Vec::new(),
            ..HydratedThread::default()
        })
    }

    async fn list_subagents(&self) -> io::Result<HashMap<String, Vec<SubagentSnapshot>>> {
        Ok(HashMap::new())
    }

    async fn subagent_transcript(
        &self,
        thread_id: &str,
        subagent_id: &str,
    ) -> io::Result<Option<SubagentTranscriptSnapshot>> {
        Ok(Some(SubagentTranscriptSnapshot {
            thread_id: thread_id.to_string(),
            subagent_id: subagent_id.to_string(),
            role: "InspectorTarget".to_string(),
            agent_type: "research".to_string(),
            model: Some("sonnet".to_string()),
            status: SubagentStatus::Running,
            started_at_ms: 100,
            completed_at_ms: None,
            activity: Some("reading".to_string()),
            has_rich_log: true,
            seq: 0,
            entries: vec![SubagentTranscriptEntry {
                kind: SubagentTranscriptEntryKind::Message,
                title: "Message".to_string(),
                detail: Some("Checking files".to_string()),
                timestamp_ms: Some(101),
            }],
            truncated: false,
        }))
    }
}

#[test]
fn wave1_attention_driven_visibility_pinned_focused_vs_background_and_render_app() {
    let mut app = build_app_with_roots();

    // Focused active r1: 1 running + 10 finished (9 completed + 1 failed)
    apply_engine_event(
        &mut app,
        TuiEngineEvent::SubagentUpdated {
            thread_id: "r1".to_string(),
            subagent: make_subagent("r1-run", "ActiveScout", SubagentStatus::Running, 900),
        },
    );
    for i in 1..=10 {
        let status = if i == 10 {
            SubagentStatus::Failed
        } else {
            SubagentStatus::Completed
        };
        apply_engine_event(
            &mut app,
            TuiEngineEvent::SubagentUpdated {
                thread_id: "r1".to_string(),
                subagent: make_subagent(&format!("r1-d{i}"), &format!("Done {i}"), status, i * 10),
            },
        );
    }

    // Background r2: 1 running + 3 completed
    apply_engine_event(
        &mut app,
        TuiEngineEvent::SubagentUpdated {
            thread_id: "r2".to_string(),
            subagent: make_subagent("r2-run", "BgWorker", SubagentStatus::Running, 50),
        },
    );
    for i in 1..=3 {
        apply_engine_event(
            &mut app,
            TuiEngineEvent::SubagentUpdated {
                thread_id: "r2".to_string(),
                subagent: make_subagent(
                    &format!("r2-d{i}"),
                    &format!("BgDone {i}"),
                    SubagentStatus::Completed,
                    i * 10,
                ),
            },
        );
    }

    // Option 2A: Focused r1 and pinned r2 keep only Running inline and collapse completed into `▸ ◈ N completed`
    let screen_initial = render_app_to_string(&app, 140, 34);
    assert!(
        screen_initial.contains("├─ ◈ ● ActiveScout"),
        "{screen_initial}"
    );
    assert!(
        screen_initial.contains("├─ ▸ ◈ 10 completed"),
        "{screen_initial}"
    );
    assert!(!screen_initial.contains("Done 10"), "{screen_initial}");
    assert!(
        screen_initial.contains("├─ ◈ ● BgWorker"),
        "{screen_initial}"
    );
    assert!(
        screen_initial.contains("└─ ▸ ◈ 3 completed"),
        "{screen_initial}"
    );
    assert!(!screen_initial.contains("BgDone 1"), "{screen_initial}");
    assert!(screen_initial.contains("1 "), "{screen_initial}");
    assert!(screen_initial.contains("2 "), "{screen_initial}");
    assert!(
        !screen_initial.contains('\u{2716}'),
        "must never use emoji cross"
    );
    assert!(
        !screen_initial.contains('\u{2699}'),
        "must never use emoji gear"
    );

    // Pinning r2 keeps r2's completed subagents collapsed under `▸ ◈ 3 completed`
    app.execute_sidebar_command(":pin r2 1");
    assert!(app.request_activate_thread("r1", true));
    let screen_pinned = render_app_to_string(&app, 140, 36);
    assert!(!screen_pinned.contains("◈ ✓ BgDone 1"), "{screen_pinned}");
    assert!(screen_pinned.contains("▸ ◈ 3 completed"), "{screen_pinned}");
    assert!(
        screen_pinned.contains("├─ ▸ ◈ 10 completed"),
        "{screen_pinned}"
    );

    // Expanding `▸ ◈ 10 completed` via Space / l / Enter reveals finished items, and `h` jumps to r1
    app.set_focus(FocusedPane::Tree);
    let r1_group_idx = app
        .thread_store
        .tree
        .nodes
        .iter()
        .position(|n| {
            matches!(
                n,
                TreeNode::SubagentGroup { parent_thread_id, .. } if parent_thread_id == "r1"
            )
        })
        .expect("r1 completed group");
    app.thread_store.tree.select_index(r1_group_idx);
    handle_key_event(&mut app, key(KeyCode::Char(' '))).unwrap();
    let screen_expanded = render_app_to_string(&app, 140, 38);
    assert!(
        screen_expanded.contains("├─ ▾ ◈ 10 completed"),
        "{screen_expanded}"
    );
    assert!(
        screen_expanded.contains("├─ ◈ ✗ Done 10"),
        "{screen_expanded}"
    );
    assert!(
        screen_expanded.contains("├─ ◈ ✓ Done 1"),
        "{screen_expanded}"
    );

    handle_key_event(&mut app, key(KeyCode::Char('h'))).unwrap();
    assert!(matches!(
        app.thread_store.tree.nodes.get(app.thread_store.tree.selected_index().unwrap()),
        Some(TreeNode::Thread(t)) if t.id == "r1"
    ));

    // Root numbering 1..9 stays untouched by virtual rows
    assert!(app.select_root_by_index(2));
    assert_eq!(app.active_thread_id(), "r2");
}

#[test]
fn guard1_selection_locks_onto_identity_across_bursts_and_inspected_stays_uncollapsed() {
    let mut app = build_app_with_roots();

    for i in 1..=10 {
        apply_engine_event(
            &mut app,
            TuiEngineEvent::SubagentUpdated {
                thread_id: "r1".to_string(),
                subagent: make_subagent(
                    &format!("r1-c{i}"),
                    &format!("R1Done {i}"),
                    SubagentStatus::Completed,
                    i * 10,
                ),
            },
        );
    }
    apply_engine_event(
        &mut app,
        TuiEngineEvent::SubagentUpdated {
            thread_id: "r2".to_string(),
            subagent: make_subagent("r2-run", "TargetWorker", SubagentStatus::Running, 50),
        },
    );
    apply_engine_event(
        &mut app,
        TuiEngineEvent::SubagentUpdated {
            thread_id: "r2".to_string(),
            subagent: make_subagent("r2-done", "OlderWorker", SubagentStatus::Completed, 20),
        },
    );

    // Select ("r2", "r2-run")
    let initial_idx = app
        .thread_store
        .tree
        .nodes
        .iter()
        .position(
            |n| matches!(n, TreeNode::Subagent { subagent_id, .. } if subagent_id == "r2-run"),
        )
        .expect("r2-run row");
    app.thread_store.tree.select_index(initial_idx);

    // Burst of SubagentUpdated spawning new active subagents above r2 shifts row index,
    // but Guard 1 keeps selection locked onto ("r2", "r2-run").
    for i in 1..=3 {
        apply_engine_event(
            &mut app,
            TuiEngineEvent::SubagentUpdated {
                thread_id: "r1".to_string(),
                subagent: make_subagent(
                    &format!("r1-burst-{i}"),
                    &format!("Burst {i}"),
                    SubagentStatus::Running,
                    200 + i,
                ),
            },
        );
    }
    let after_burst_idx = app.thread_store.tree.selected_index().unwrap();
    assert_ne!(after_burst_idx, initial_idx);
    assert!(matches!(
        app.thread_store.tree.nodes.get(after_burst_idx),
        Some(TreeNode::Subagent {
            parent_thread_id,
            subagent_id,
            ..
        }) if parent_thread_id == "r2" && subagent_id == "r2-run"
    ));

    // Completing r2-run on background r2 falls back gracefully to r2's SubagentGroup
    apply_engine_event(
        &mut app,
        TuiEngineEvent::SubagentUpdated {
            thread_id: "r2".to_string(),
            subagent: make_subagent("r2-run", "TargetWorker", SubagentStatus::Completed, 50),
        },
    );
    let after_fold_idx = app.thread_store.tree.selected_index().unwrap();
    assert!(matches!(
        app.thread_store.tree.nodes.get(after_fold_idx),
        Some(TreeNode::SubagentGroup {
            parent_thread_id,
            hidden_count: 2,
            is_older_overflow: false,
            ..
        }) if parent_thread_id == "r2"
    ));

    // Currently inspected subagent stays uncollapsed even outside top-8 window on r1
    assert!(!app.thread_store.tree.nodes.iter().any(|n| matches!(
        n,
        TreeNode::Subagent { subagent_id, .. } if subagent_id == "r1-c1"
    )));
    app.inspect_subagent("r1", "r1-c1");
    assert!(app.thread_store.tree.nodes.iter().any(|n| matches!(
        n,
        TreeNode::Subagent {
            parent_thread_id,
            subagent_id,
            ..
        } if parent_thread_id == "r1" && subagent_id == "r1-c1"
    )));
}

#[tokio::test]
async fn guard3_e2e_clear_provider_switch_and_resume_clear_subagents_and_inspection() {
    let engine = MockInspectorEngine::new();
    let (key_tx, key_rx) = mpsc::unbounded_channel();
    let app = App::new();
    let mut term = Terminal::new(TestBackend::new(120, 32)).expect("terminal");

    let engine_task_ref = Arc::clone(&engine);
    let engine_driver_ref = Arc::clone(&engine);
    let driver_task = async move {
        for _ in 0..40 {
            if engine_driver_ref.state.lock().unwrap().event_tx.is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }

        // Seed subagents on r1 and r2, inspect r1's subagent via Enter in MANAGE
        engine_driver_ref.emit(TuiEngineEvent::SubagentUpdated {
            thread_id: "r1".to_string(),
            subagent: make_subagent("r1-sa", "R1Worker", SubagentStatus::Running, 100),
        });
        engine_driver_ref.emit(TuiEngineEvent::SubagentUpdated {
            thread_id: "r2".to_string(),
            subagent: make_subagent("r2-sa", "R2Worker", SubagentStatus::Running, 100),
        });
        tokio::time::sleep(Duration::from_millis(30)).await;

        let _ = key_tx.send(Event::Key(ctrl('g')));
        let _ = key_tx.send(Event::Key(key(KeyCode::Down)));
        let _ = key_tx.send(Event::Key(key(KeyCode::Enter)));
        tokio::time::sleep(Duration::from_millis(20)).await;

        // 1. Ctrl+G enters read-only inspector; Esc returns to parent Composer; /:clear resets session
        let _ = key_tx.send(Event::Key(ctrl('g')));
        let _ = key_tx.send(Event::Key(key(KeyCode::Esc)));
        send_text(&key_tx, "/:clear");
        let _ = key_tx.send(Event::Key(key(KeyCode::Enter)));
        let notified = engine_driver_ref
            .state
            .lock()
            .unwrap()
            .action_notify
            .clone();
        timeout(Duration::from_millis(400), notified.notified())
            .await
            .expect("reset_thread_session called");
        assert_eq!(
            engine_driver_ref.state.lock().unwrap().reset_calls,
            vec!["r1".to_string()]
        );

        // 2. Re-seed r1 subagent, switch provider via `/:agent` + `s` -> triggers ProviderSwitched
        engine_driver_ref.emit(TuiEngineEvent::SubagentUpdated {
            thread_id: "r1".to_string(),
            subagent: make_subagent("r1-sa-2", "R1Worker2", SubagentStatus::Running, 200),
        });
        tokio::time::sleep(Duration::from_millis(20)).await;
        send_text(&key_tx, "/:agent");
        let _ = key_tx.send(Event::Key(key(KeyCode::Enter)));
        let _ = key_tx.send(Event::Key(key(KeyCode::Down)));
        let _ = key_tx.send(Event::Key(key(KeyCode::Char('s'))));
        timeout(Duration::from_millis(400), notified.notified())
            .await
            .expect("switch_thread_provider called");
        assert_eq!(
            engine_driver_ref.state.lock().unwrap().provider_switches,
            vec![("r1".to_string(), "claude".to_string())]
        );

        // 3. Re-seed r1 subagent, resume session via `/:resume` + `Enter` -> triggers apply_resumed_thread
        engine_driver_ref.emit(TuiEngineEvent::SubagentUpdated {
            thread_id: "r1".to_string(),
            subagent: make_subagent("r1-sa-3", "R1Worker3", SubagentStatus::Running, 300),
        });
        tokio::time::sleep(Duration::from_millis(20)).await;
        send_text(&key_tx, "/:resume");
        let _ = key_tx.send(Event::Key(key(KeyCode::Enter)));
        tokio::time::sleep(Duration::from_millis(40)).await;
        let _ = key_tx.send(Event::Key(key(KeyCode::Enter)));
        timeout(Duration::from_millis(400), notified.notified())
            .await
            .expect("resume_agent_session called");
        assert_eq!(
            engine_driver_ref.state.lock().unwrap().resumed_calls,
            vec![("r1".to_string(), "sess-resumed-1".to_string())]
        );

        tokio::time::sleep(Duration::from_millis(30)).await;
        let _ = key_tx.send(Event::Key(ctrl('g')));
        let _ = key_tx.send(Event::Key(ctrl('c')));
    };

    let (run_res, _) = tokio::join!(
        timeout(
            Duration::from_secs(2),
            run_with_engine_events_exit(&mut term, app, engine_task_ref, key_rx),
        ),
        driver_task
    );
    let exit = run_res.expect("runner timeout").expect("run ok");
    assert_eq!(exit, TuiExitReason::Quit);

    // Final rendered buffer must show r2's subagent intact while r1's subagents were wiped
    let buf = term.backend().buffer();
    let mut final_screen = String::new();
    for y in 0..buf.area.height {
        for x in 0..buf.area.width {
            final_screen.push_str(buf[(x, y)].symbol());
        }
        final_screen.push('\n');
    }
    assert!(final_screen.contains("R2Worker"), "{final_screen}");
    assert!(!final_screen.contains("R1Worker"), "{final_screen}");
}

#[test]
fn default_show_subagents_false_hides_bottom_strip_with_settings_toggle_and_status_count() {
    let mut app = build_app_with_roots();
    assert!(!app.ui_prefs.chrome_visibility.show_subagents);

    apply_engine_event(
        &mut app,
        TuiEngineEvent::SubagentUpdated {
            thread_id: "r1".to_string(),
            subagent: make_subagent("sa-1", "StripToggleWorker", SubagentStatus::Running, 100),
        },
    );

    let off_screen = render_app_to_string(&app, 140, 28);
    assert!(
        !off_screen.contains("Agent(research:"),
        "bottom Subagents strip must be hidden by default:\n{off_screen}"
    );
    assert!(
        off_screen.contains("1 active subagent"),
        "global footer active subagent count must stay visible when show_subagents=false:\n{off_screen}"
    );
    assert!(
        off_screen.contains("├─ ◈ ● StripToggleWorker"),
        "sidebar virtual row must remain visible:\n{off_screen}"
    );

    // Open Settings modal, navigate to `Subagent strip` row, toggle it on, and verify status bar & strip appear
    assert!(app.execute_slash_command("/settings", false));

    for _ in 0..25 {
        handle_key_event(&mut app, key(KeyCode::Down)).unwrap();
        let modal_view = render_app_to_string(&app, 140, 34);
        if modal_view.contains("▌ [ ] Subagent strip") {
            handle_key_event(&mut app, key(KeyCode::Char(' '))).unwrap();
            break;
        }
    }
    let settings_screen = render_app_to_string(&app, 140, 34);
    assert!(
        settings_screen.contains("Subagent strip"),
        "{settings_screen}"
    );
    assert!(
        app.ui_prefs.chrome_visibility.show_subagents,
        "Settings modal must allow toggling Subagent strip on"
    );
    assert!(
        app.ui_prefs.chrome_visibility.show_footer_subagents,
        "Toggling Subagent strip must leave show_footer_subagents enabled"
    );
    handle_key_event(&mut app, key(KeyCode::Esc)).unwrap();

    let on_screen = render_app_to_string(&app, 140, 28);
    assert!(on_screen.contains("1 active subagent"), "{on_screen}");
    assert!(
        on_screen.contains("Agent(research: StripToggleWorker)"),
        "{on_screen}"
    );
}

#[test]
fn non_destructive_guards_on_virtual_subagent_rows() {
    let mut app = build_app_with_roots();
    apply_engine_event(
        &mut app,
        TuiEngineEvent::SubagentUpdated {
            thread_id: "r1".to_string(),
            subagent: make_subagent("sa-guard", "ReadOnlyWorker", SubagentStatus::Running, 100),
        },
    );

    app.set_focus(FocusedPane::Tree);
    let sa_idx = app
        .thread_store
        .tree
        .nodes
        .iter()
        .position(
            |n| matches!(n, TreeNode::Subagent { subagent_id, .. } if subagent_id == "sa-guard"),
        )
        .expect("sa-guard row");
    app.thread_store.tree.select_index(sa_idx);
    app.pending_actions.clear();

    // `j` moves selection down without mutating or failing
    let next_before = app.thread_store.tree.selected_index();
    handle_key_event(&mut app, key(KeyCode::Char('j'))).unwrap();
    assert_ne!(app.thread_store.tree.selected_index(), next_before);
    assert!(app.pending_actions.is_empty());

    // `d` refuses Running subagents; other mutating keys show read-only notice
    app.thread_store.tree.select_index(sa_idx);
    app.interaction.status_notice = None;
    handle_key_event(&mut app, key(KeyCode::Char('d'))).unwrap();
    assert_eq!(
        app.interaction.status_notice.as_deref(),
        Some("Running subagents cannot be dismissed")
    );
    assert!(app.pending_actions.is_empty());
    assert!(app.modals.thread_delete().is_none());

    for ch in ['r', 'f', 'a', 's', 'p'] {
        app.interaction.status_notice = None;
        handle_key_event(&mut app, key(KeyCode::Char(ch))).unwrap();
        assert!(
            app.interaction
                .status_notice
                .as_deref()
                .is_some_and(|s| s.contains("read-only")),
            "key '{ch}' must show read-only notice on virtual subagent"
        );
        assert!(app.pending_actions.is_empty());
        assert!(app.interaction.rename_prompt.is_none());
        assert!(app.modals.active.is_none());
        assert!(app.modals.thread_delete().is_none());
    }

    for cmd in [
        "/join",
        "/fork",
        "/rename Nope",
        "/delete",
        "/pin",
        "/clear",
    ] {
        app.interaction.status_notice = None;
        assert!(app.execute_slash_command(cmd, true));
        assert!(
            app.interaction
                .status_notice
                .as_deref()
                .is_some_and(|s| s.contains("read-only")),
            "palette command '{cmd}' must show read-only notice on virtual subagent"
        );
        assert!(app.pending_actions.is_empty());
        assert!(app.modals.active.is_none());
        assert!(app.modals.thread_delete().is_none());
    }

    // Enter inspects subagent non-destructively without changing active_thread_id
    let thread_count = app.thread_store.threads.len();
    handle_key_event(&mut app, key(KeyCode::Enter)).unwrap();
    assert_eq!(app.thread_store.threads.len(), thread_count);
    assert_eq!(app.active_thread_id(), "r1");
    assert_eq!(
        app.interaction.inspected_subagent,
        Some(("r1".to_string(), "sa-guard".to_string()))
    );
}

fn render_and_apply(app: &mut App, width: u16, height: u16) -> String {
    let mut term = Terminal::new(TestBackend::new(width, height)).expect("terminal");
    draw_frame_mut(&mut term, app).expect("draw_frame_mut");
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
fn guard2_sticky_bottom_auto_follow_pauses_on_scroll_up_and_resumes_at_end() {
    let mut app = build_app_with_roots();
    apply_engine_event(
        &mut app,
        TuiEngineEvent::SubagentUpdated {
            thread_id: "r1".to_string(),
            subagent: make_subagent("sa-follow", "FollowWorker", SubagentStatus::Running, 100),
        },
    );
    app.inspect_subagent("r1", "sa-follow");
    app.set_focus(FocusedPane::Transcript);

    let mk_snapshot = |count: usize| SubagentTranscriptSnapshot {
        thread_id: "r1".to_string(),
        subagent_id: "sa-follow".to_string(),
        role: "FollowWorker".to_string(),
        agent_type: "research".to_string(),
        model: Some("gemini-3-pro".to_string()),
        status: SubagentStatus::Running,
        started_at_ms: 100,
        completed_at_ms: None,
        activity: Some("streaming output".to_string()),
        has_rich_log: true,
        seq: 0,
        entries: (0..count)
            .map(|i| SubagentTranscriptEntry {
                kind: SubagentTranscriptEntryKind::Message,
                title: format!("Step {i}"),
                detail: Some(format!("Observed line {i} from child transcript log")),
                timestamp_ms: Some(100 + i as u64),
            })
            .collect(),
        truncated: false,
    };

    app.apply_subagent_transcript_loaded("r1", "sa-follow", Some(mk_snapshot(30)));
    let _ = render_and_apply(&mut app, 100, 18);
    assert!(app.interaction.subagent_inspector_scroll.auto_follow);
    let initial_max = app.interaction.subagent_inspector_scroll.max_scroll;
    assert!(initial_max > 0);
    assert_eq!(
        app.interaction.subagent_inspector_scroll.scroll_y,
        initial_max
    );

    // Grow transcript while auto_follow == true -> stays pinned at new bottom
    app.apply_subagent_transcript_loaded("r1", "sa-follow", Some(mk_snapshot(45)));
    let _ = render_and_apply(&mut app, 100, 18);
    let grown_max = app.interaction.subagent_inspector_scroll.max_scroll;
    assert!(grown_max > initial_max);
    assert_eq!(
        app.interaction.subagent_inspector_scroll.scroll_y,
        grown_max
    );

    // Scroll up -> pauses auto_follow
    handle_key_event(&mut app, key(KeyCode::PageUp)).unwrap();
    assert!(!app.interaction.subagent_inspector_scroll.auto_follow);
    let paused_y = app.interaction.subagent_inspector_scroll.scroll_y;
    assert!(paused_y < grown_max);

    // New live transcript update while paused must NOT yank scroll_y back to bottom
    app.apply_subagent_transcript_loaded("r1", "sa-follow", Some(mk_snapshot(60)));
    let _ = render_and_apply(&mut app, 100, 18);
    let latest_max = app.interaction.subagent_inspector_scroll.max_scroll;
    assert!(latest_max > grown_max);
    assert!(!app.interaction.subagent_inspector_scroll.auto_follow);
    assert_eq!(app.interaction.subagent_inspector_scroll.scroll_y, paused_y);

    // Pressing `End` (or `G`) resumes sticky-bottom auto-follow immediately
    handle_key_event(&mut app, key(KeyCode::End)).unwrap();
    assert!(app.interaction.subagent_inspector_scroll.auto_follow);
    assert_eq!(
        app.interaction.subagent_inspector_scroll.scroll_y,
        latest_max
    );
}

#[test]
fn three_pin_stage_mounts_subagent_inspector_and_demounts_on_pin_refocus() {
    let mut app = App::new();
    apply_hydrated_session(
        &mut app,
        &HydratedSession {
            active_thread_id: "r1".to_string(),
            threads: vec![
                HydratedThread {
                    id: "r1".to_string(),
                    title: "Pin A".to_string(),
                    turns: Vec::new(),
                    custom_name: None,
                    agent_provider: Some("agy".to_string()),
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "c1".to_string(),
                    title: "Pin B".to_string(),
                    turns: Vec::new(),
                    custom_name: None,
                    agent_provider: Some("agy".to_string()),
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "r2".to_string(),
                    title: "Pin C".to_string(),
                    turns: Vec::new(),
                    custom_name: None,
                    agent_provider: Some("agy".to_string()),
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "u1".to_string(),
                    title: "Unpinned".to_string(),
                    turns: Vec::new(),
                    custom_name: None,
                    agent_provider: Some("agy".to_string()),
                    ..HydratedThread::default()
                },
            ],
        },
    );
    apply_engine_event(
        &mut app,
        TuiEngineEvent::ThreadMetadataUpdated {
            meta: vec![
                make_meta("r1", None, Some("agy")),
                make_meta("c1", Some("r1"), Some("agy")),
                make_meta("r2", None, Some("agy")),
                make_meta("u1", None, Some("agy")),
            ],
        },
    );
    app.execute_sidebar_command(":pin r1 1");
    app.execute_sidebar_command(":pin c1 1");
    app.execute_sidebar_command(":pin r2 3");
    apply_engine_event(
        &mut app,
        TuiEngineEvent::SubagentUpdated {
            thread_id: "r1".to_string(),
            subagent: make_subagent("sa-stage", "StageScout", SubagentStatus::Running, 500),
        },
    );

    // 3 pins + pin focus -> Stage de-mounted (`1/2 + 1/4 + 1/4`)
    let _ = render_and_apply(&mut app, 140, 34);
    assert_eq!(app.split.rendered_panes.len(), 3);

    // Selecting virtual subagent in ᛇ Grein mounts Stage (`1/4`, `2x2`) showing READ-ONLY inspector
    app.set_focus(FocusedPane::Tree);
    let sa_idx = app
        .thread_store
        .tree
        .nodes
        .iter()
        .position(
            |n| matches!(n, TreeNode::Subagent { subagent_id, .. } if subagent_id == "sa-stage"),
        )
        .expect("sa-stage row");
    app.thread_store.tree.select_index(sa_idx);
    handle_key_event(&mut app, key(KeyCode::Enter)).unwrap();

    assert_eq!(
        app.interaction.inspected_subagent,
        Some(("r1".to_string(), "sa-stage".to_string()))
    );
    let screen = render_and_apply(&mut app, 140, 34);
    assert_eq!(app.split.rendered_panes.len(), 4);
    assert!(screen.contains("READ-ONLY"), "{screen}");
    assert!(screen.contains("◈ StageScout"), "{screen}");

    // Refocusing back onto pinned pane clears inspector and de-mounts Stage (`1/2` reclaimed)
    let pin_a_slot: SlotId = app
        .split
        .pinned_slot_for_thread("r1")
        .expect("r1 pinned slot");
    assert!(app.focus_split_slot(pin_a_slot));
    assert!(app.interaction.inspected_subagent.is_none());
    let _ = render_and_apply(&mut app, 140, 34);
    assert_eq!(app.split.rendered_panes.len(), 3);
}
