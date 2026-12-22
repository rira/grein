use std::io;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers, MouseEvent, MouseEventKind};
use grein_core::ThreadKind;
use grein_tui::app::{ActiveModal, App, AppAction, FocusedPane};
use grein_tui::engine_port::{
    AgentOptionsSnapshot, AgentSessionListResult, AgentSessionSummary, AgentSlashCommand,
    HydratedSession, HydratedThread, HydratedTurn, ThreadMeta, TuiEngineEvent, TuiEnginePort,
};
use grein_tui::runner::{
    apply_engine_event, apply_hydrated_session, draw_frame_mut, handle_event,
    run_with_engine_events,
};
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

fn type_str(app: &mut App, text: &str) {
    for ch in text.chars() {
        app.handle_key_event(key(KeyCode::Char(ch)));
    }
}

fn render_screen(terminal: &Terminal<TestBackend>) -> String {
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

async fn wait_for(label: &str, mut cond: impl FnMut() -> bool) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while !cond() {
        if tokio::time::Instant::now() >= deadline {
            panic!("timed out waiting for: {label}");
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

fn setup_session_app() -> App {
    let mut app = App::new();
    apply_hydrated_session(
        &mut app,
        &HydratedSession {
            active_thread_id: "t-1".to_string(),
            threads: vec![
                HydratedThread {
                    id: "t-1".to_string(),
                    title: "Main".to_string(),
                    custom_name: None,
                    agent_provider: Some("agy".to_string()),
                    turns: Vec::new(),
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "t-2".to_string(),
                    title: "Side".to_string(),
                    custom_name: None,
                    agent_provider: Some("claude".to_string()),
                    turns: Vec::new(),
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
                    thread_id: "t-1".to_string(),
                    kind: ThreadKind::Agent,
                    cwd: Some("/repos/grein".to_string()),
                    agent_provider: Some("agy".to_string()),
                    ..ThreadMeta::default()
                },
                ThreadMeta {
                    thread_id: "t-2".to_string(),
                    kind: ThreadKind::Agent,
                    cwd: Some("/repos/other".to_string()),
                    agent_provider: Some("claude".to_string()),
                    ..ThreadMeta::default()
                },
            ],
        },
    );
    app.pending_actions.clear();
    app
}

#[test]
fn resume_and_conversation_commands_intercept_and_prefill_query_without_send_turn() {
    let mut app = setup_session_app();
    app.set_focus(FocusedPane::Composer);

    for cmd in [
        "/:resume",
        "/:conversation",
        "/:conversations",
    ] {
        app.pending_actions.clear();
        app.modals.active = None;
        app.submit_composer_prompt(cmd);
        assert_eq!(app.top_modal(), Some(ActiveModal::SessionPicker));
        let modal = app.session_picker().expect("modal open");
        assert!(modal.loading);
        assert_eq!(modal.query, "");
        assert_eq!(
            app.pending_actions.pop_front(),
            Some(AppAction::ListAgentSessions {
                thread_id: "t-1".to_string(),
                cwd: Some("/repos/grein".to_string()),
            })
        );
        assert!(
            !app.pending_actions
                .iter()
                .any(|a| matches!(a, AppAction::SendPrompt { .. })),
            "'{cmd}' must never emit SendPrompt"
        );
    }

    for bare in [
        "/resume",
        "/conversation",
        "/conversations",
        "/resume auth bug",
        "/conversation billing",
    ] {
        app.thread_store
            .thread_statuses
            .insert("t-1".to_string(), "idle".to_string());
        app.pending_actions.clear();
        app.modals.active = None;
        app.submit_composer_prompt(bare);
        assert_eq!(
            app.top_modal(),
            None,
            "bare '{bare}' must forward to agent without opening SessionPicker"
        );
        assert_eq!(
            app.pending_actions.pop_front(),
            Some(AppAction::SendPrompt {
                thread_id: "t-1".to_string(),
                prompt: bare.to_string(),
            })
        );
    }

    for (cmd, expected_query) in [
        ("/:resume auth bug", "auth bug"),
        ("/:conversation billing", "billing"),
        ("/:resume refactor", "refactor"),
        ("/:conversations   api fix  ", "api fix"),
    ] {
        app.pending_actions.clear();
        app.modals.active = None;
        app.submit_composer_prompt(cmd);
        let modal = app.session_picker().expect("modal open");
        assert_eq!(modal.query, expected_query);
        assert_eq!(modal.cursor, expected_query.len());
        assert_eq!(
            app.pending_actions.pop_front(),
            Some(AppAction::ListAgentSessions {
                thread_id: "t-1".to_string(),
                cwd: Some("/repos/grein".to_string()),
            })
        );
    }

    app.modals.active = None;
    app.open_command_palette("resume oauth");
    app.handle_key_event(key(KeyCode::Enter));
    let modal = app.session_picker().expect("palette opens modal");
    assert_eq!(modal.query, "oauth");
}

#[test]
fn session_picker_filtering_dir_auto_fallback_toggle_unsupported_and_navigation() {
    let mut app = setup_session_app();
    app.open_session_picker("", false);

    let mut terminal = Terminal::new(TestBackend::new(110, 28)).unwrap();
    draw_frame_mut(&mut terminal, &mut app).unwrap();
    let loading_screen = render_screen(&terminal);
    assert!(
        loading_screen.contains("Loading agent sessions..."),
        "{loading_screen}"
    );

    // 1. All sessions in other directories -> auto-falls back to [all dirs]
    app.apply_agent_sessions_listed(
        "t-1",
        AgentSessionListResult {
            supported: true,
            provider_id: Some("agy".to_string()),
            sessions: vec![
                AgentSessionSummary {
                    session_id: "sess-aaa-1111".to_string(),
                    cwd: Some("/repos/elsewhere".to_string()),
                    title: Some("Elsewhere Investigation".to_string()),
                    updated_at: Some("2026-12-01".to_string()),
                },
                AgentSessionSummary {
                    session_id: "sess-bbb-2222".to_string(),
                    cwd: Some("/repos/backend".to_string()),
                    title: Some("Backend Migration".to_string()),
                    updated_at: Some("2026-12-02".to_string()),
                },
            ],
        },
    );
    let modal = app.session_picker().unwrap();
    assert!(!modal.loading);
    assert!(!modal.only_this_dir, "zero cwd matches must auto-fallback to all dirs");
    assert_eq!(modal.filtered_sessions().len(), 2);

    // 2. Populated with a matching cwd -> defaults to [this dir] and filters client-side
    app.apply_agent_sessions_listed(
        "t-1",
        AgentSessionListResult {
            supported: true,
            provider_id: Some("agy".to_string()),
            sessions: vec![
                AgentSessionSummary {
                    session_id: "sess-grein-1".to_string(),
                    cwd: Some("/repos/grein/".to_string()),
                    title: Some("Fix OAuth Flow".to_string()),
                    updated_at: Some("2026-12-05".to_string()),
                },
                AgentSessionSummary {
                    session_id: "sess-other-1".to_string(),
                    cwd: Some("/repos/other".to_string()),
                    title: Some("Other Repo Task".to_string()),
                    updated_at: Some("2026-12-04".to_string()),
                },
                AgentSessionSummary {
                    session_id: "sess-grein-2".to_string(),
                    cwd: Some("/repos/grein".to_string()),
                    title: Some("Add Slash Popup".to_string()),
                    updated_at: Some("2026-12-06".to_string()),
                },
            ],
        },
    );
    {
        let modal = app.session_picker().unwrap();
        assert!(modal.only_this_dir);
        assert_eq!(modal.filtered_sessions().len(), 2);
    }

    draw_frame_mut(&mut terminal, &mut app).unwrap();
    let dir_screen = render_screen(&terminal);
    assert!(dir_screen.contains("[this dir]"), "{dir_screen}");
    assert!(dir_screen.contains("Fix OAuth Flow"), "{dir_screen}");
    assert!(!dir_screen.contains("Other Repo Task"), "{dir_screen}");

    // Tab toggles to [all dirs] and back to [this dir]; Ctrl+A moves cursor to start without toggling scope
    app.handle_key_event(key(KeyCode::Tab));
    assert!(!app.session_picker().unwrap().only_this_dir);
    assert_eq!(
        app.session_picker().unwrap().filtered_sessions().len(),
        3
    );
    app.handle_key_event(ctrl('a'));
    assert!(!app.session_picker().unwrap().only_this_dir);
    app.handle_key_event(key(KeyCode::Tab));
    assert!(app.session_picker().unwrap().only_this_dir);
    assert_eq!(
        app.session_picker().unwrap().filtered_sessions().len(),
        2
    );

    // Substring filter across title, session_id, cwd, updated_at
    app.handle_key_event(key(KeyCode::Tab)); // all dirs
    type_str(&mut app, "other-1");
    assert_eq!(
        app.session_picker()
            .unwrap()
            .filtered_sessions()
            .iter()
            .map(|s| s.session_id.as_str())
            .collect::<Vec<_>>(),
        vec!["sess-other-1"]
    );
    app.handle_key_event(ctrl('u'));
    type_str(&mut app, "2026-12-06");
    assert_eq!(
        app.session_picker()
            .unwrap()
            .filtered_sessions()
            .iter()
            .map(|s| s.session_id.as_str())
            .collect::<Vec<_>>(),
        vec!["sess-grein-2"]
    );
    app.handle_key_event(ctrl('u'));
    assert_eq!(
        app.session_picker().unwrap().filtered_sessions().len(),
        3
    );

    // Down / Up / PageDown / PageUp / Mouse scroll navigation
    app.handle_key_event(key(KeyCode::Down));
    assert_eq!(app.session_picker().unwrap().selected_idx, 1);
    app.handle_key_event(key(KeyCode::PageDown));
    assert_eq!(app.session_picker().unwrap().selected_idx, 2);
    app.handle_key_event(key(KeyCode::Up));
    assert_eq!(app.session_picker().unwrap().selected_idx, 1);
    app.handle_key_event(key(KeyCode::PageUp));
    assert_eq!(app.session_picker().unwrap().selected_idx, 0);
    handle_event(
        &mut app,
        Event::Mouse(MouseEvent {
            kind: MouseEventKind::ScrollDown,
            column: 40,
            row: 12,
            modifiers: KeyModifiers::NONE,
        }),
    )
    .unwrap();
    assert_eq!(app.session_picker().unwrap().selected_idx, 1);

    // Enter dispatches ResumeAgentSession and closes modal
    app.pending_actions.clear();
    app.handle_key_event(key(KeyCode::Enter));
    assert!(app.session_picker().is_none());
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::ResumeAgentSession {
            thread_id: "t-1".to_string(),
            session_id: "sess-other-1".to_string(),
            cwd: Some("/repos/other".to_string()),
            title: Some("Other Repo Task".to_string()),
        })
    );

    // Unsupported provider renders clear notice and Esc closes
    app.open_session_picker("", false);
    app.apply_agent_sessions_listed(
        "t-1",
        AgentSessionListResult {
            supported: false,
            provider_id: Some("codex".to_string()),
            sessions: Vec::new(),
        },
    );
    draw_frame_mut(&mut terminal, &mut app).unwrap();
    let unsupported_screen = render_screen(&terminal);
    assert!(
        unsupported_screen.contains("does not support listing/resuming sessions"),
        "{unsupported_screen}"
    );
    app.handle_key_event(key(KeyCode::Esc));
    assert!(app.session_picker().is_none());
}

#[test]
fn slash_popup_renders_descriptions_cycles_completes_and_dismisses() {
    let mut app = setup_session_app();
    apply_engine_event(
        &mut app,
        TuiEngineEvent::AgentCommandsUpdated {
            thread_id: "t-1".to_string(),
            commands: vec![
                AgentSlashCommand {
                    name: "review".to_string(),
                    description: "Review git diff".to_string(),
                    arg_hint: None,
                },
                AgentSlashCommand {
                    name: "compact".to_string(),
                    description: "Compact session context".to_string(),
                    arg_hint: None,
                },
                AgentSlashCommand {
                    name: "cost".to_string(),
                    description: "Show session cost".to_string(),
                    arg_hint: None,
                },
            ],
        },
    );
    app.set_focus(FocusedPane::Composer);

    let mut terminal = Terminal::new(TestBackend::new(110, 28)).unwrap();

    // Typing bare '/' renders popup with ONLY ACP commands and descriptions (no Grein built-ins)
    type_str(&mut app, "/");
    let cands = app.slash_popup_candidates();
    assert!(!cands.iter().any(|c| c.command == "/clear"));
    assert!(!cands.iter().any(|c| c.command == "/resume"));
    assert!(!cands.iter().any(|c| c.command == "/conversation"));
    assert!(cands.iter().any(|c| c.command == "/review"));
    assert!(cands.iter().any(|c| c.command == "/compact"));
    assert!(cands.iter().any(|c| c.command == "/cost"));
    draw_frame_mut(&mut terminal, &mut app).unwrap();
    let popup_screen = render_screen(&terminal);
    assert!(
        popup_screen.contains("/review") && popup_screen.contains("Review git diff"),
        "{popup_screen}"
    );
    assert!(
        !popup_screen.contains("/resume"),
        "bare '/' popup must not inject Grein /resume:\n{popup_screen}"
    );

    // Down / Ctrl+N / Up / Ctrl+P cycle selection cleanly
    assert_eq!(app.selected_slash_popup_index(cands.len()), 0);
    app.handle_key_event(key(KeyCode::Down));
    assert_eq!(app.selected_slash_popup_index(cands.len()), 1);
    app.handle_key_event(ctrl('n'));
    assert_eq!(app.selected_slash_popup_index(cands.len()), 2);
    app.handle_key_event(ctrl('p'));
    assert_eq!(app.selected_slash_popup_index(cands.len()), 1);
    app.handle_key_event(key(KeyCode::Up));
    assert_eq!(app.selected_slash_popup_index(cands.len()), 0);

    // Typing '/res' falls back to /:resume guidance without hijacking Enter
    app.thread_store
        .thread_statuses
        .insert("t-1".to_string(), "idle".to_string());
    app.pending_actions.clear();
    type_str(&mut app, "res");
    assert_eq!(
        app.slash_popup_candidates()
            .into_iter()
            .map(|c| c.command)
            .collect::<Vec<_>>(),
        vec!["/:resume", "/:resume-queue", "/:resize", "/:resizesplit"]
    );
    app.handle_key_event(key(KeyCode::Enter));
    assert!(app.session_picker().is_none());
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::SendPrompt {
            thread_id: "t-1".to_string(),
            prompt: "/res".to_string(),
        })
    );

    // Typing '/:res' narrows to /:resume (and /:resume-queue), Right completes without submitting
    type_str(&mut app, "/:res");
    assert_eq!(
        app.slash_popup_candidates()
            .into_iter()
            .map(|c| c.command)
            .collect::<Vec<_>>(),
        vec!["/:resume", "/:resume-queue", "/:resize", "/:resizesplit"]
    );
    app.handle_key_event(key(KeyCode::Right));
    assert_eq!(app.composer_input(), "/:resume");
    assert!(app.session_picker().is_none());

    // Enter on complete '/:resume' submits and opens SessionPickerModal
    app.handle_key_event(key(KeyCode::Enter));
    assert!(app.session_picker().is_some());
    app.handle_key_event(key(KeyCode::Esc));
    assert!(app.session_picker().is_none());

    // Typing partial '/:res' + Enter completes and opens SessionPickerModal directly
    type_str(&mut app, "/:res");
    app.handle_key_event(key(KeyCode::Enter));
    assert!(app.session_picker().is_some());
    assert!(app.composer_input().is_empty());
    app.handle_key_event(key(KeyCode::Esc));
    assert!(app.session_picker().is_none());

    // '/:' popup shows Grein commands with descriptions, Tab completes, Esc dismisses
    type_str(&mut app, "/:co");
    let colon_cands = app.slash_popup_candidates();
    assert!(colon_cands.iter().any(|c| c.command == "/:conversation"));
    assert!(colon_cands.iter().any(|c| c.command == "/:colors"));
    draw_frame_mut(&mut terminal, &mut app).unwrap();
    let colon_screen = render_screen(&terminal);
    assert!(colon_screen.contains("/:colors"), "{colon_screen}");

    app.handle_key_event(key(KeyCode::Esc));
    assert!(!app.has_visible_slash_popup());
    type_str(&mut app, "l"); // "/:col" re-opens popup
    assert!(app.has_visible_slash_popup());
    app.handle_key_event(key(KeyCode::Tab));
    assert_eq!(app.composer_input(), "/:colors");
}

#[tokio::test]
async fn runner_resumes_reused_and_new_threads_hydrates_commands_eagerly_and_nonblocking_meta() {
    struct ResumeAndEagerEngine {
        meta_gate: Arc<Notify>,
        calls: Mutex<Vec<String>>,
        resume_reuses_thread: Mutex<bool>,
    }

    #[async_trait::async_trait]
    impl TuiEnginePort for ResumeAndEagerEngine {
        async fn hydrate_session(&self) -> io::Result<HydratedSession> {
            self.calls.lock().unwrap().push("hydrate_session".into());
            Ok(HydratedSession {
                active_thread_id: "t-1".to_string(),
                threads: vec![
                    HydratedThread {
                        id: "t-1".to_string(),
                        title: "Main".to_string(),
                        custom_name: None,
                        agent_provider: Some("agy".to_string()),
                        turns: Vec::new(),
                        ..HydratedThread::default()
                    },
                    HydratedThread {
                        id: "t-2".to_string(),
                        title: "Second".to_string(),
                        custom_name: None,
                        agent_provider: Some("agy".to_string()),
                        turns: Vec::new(),
                        ..HydratedThread::default()
                    },
                ],
            })
        }
        async fn send_turn(&self, _thread_id: &str, _prompt: &str) -> io::Result<()> {
            Ok(())
        }
        async fn fork_thread(&self, _thread_id: &str, _anchor_id: &str) -> io::Result<String> {
            Ok("t-fork".to_string())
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
            self.calls.lock().unwrap().push("thread_metadata".into());
            self.meta_gate.notified().await;
            Ok(vec![
                ThreadMeta {
                    thread_id: "t-1".to_string(),
                    kind: ThreadKind::Agent,
                    cwd: Some("/repos/grein".to_string()),
                    agent_provider: Some("agy".to_string()),
                    ..ThreadMeta::default()
                },
                ThreadMeta {
                    thread_id: "t-2".to_string(),
                    kind: ThreadKind::Agent,
                    cwd: Some("/repos/grein".to_string()),
                    agent_provider: Some("agy".to_string()),
                    ..ThreadMeta::default()
                },
            ])
        }
        async fn agent_options(&self, thread_id: &str) -> io::Result<AgentOptionsSnapshot> {
            self.calls
                .lock()
                .unwrap()
                .push(format!("agent_options:{thread_id}"));
            Ok(AgentOptionsSnapshot {
                thread_id: thread_id.to_string(),
                config_options: Vec::new(),
                available_commands: vec![AgentSlashCommand {
                    name: format!("cmd-{thread_id}"),
                    description: format!("Command for {thread_id}"),
                    arg_hint: None,
                }],
            })
        }
        async fn list_agent_sessions(
            &self,
            thread_id: &str,
            _cwd: Option<&str>,
        ) -> io::Result<AgentSessionListResult> {
            self.calls
                .lock()
                .unwrap()
                .push(format!("list_agent_sessions:{thread_id}"));
            Ok(AgentSessionListResult {
                supported: true,
                provider_id: Some("agy".to_string()),
                sessions: vec![
                    AgentSessionSummary {
                        session_id: "s-reused".to_string(),
                        cwd: Some("/repos/grein".to_string()),
                        title: Some("Reused Chat".to_string()),
                        updated_at: Some("2026-12-06".to_string()),
                    },
                    AgentSessionSummary {
                        session_id: "s-new".to_string(),
                        cwd: Some("/repos/grein".to_string()),
                        title: Some("New Thread Chat".to_string()),
                        updated_at: Some("2026-12-06".to_string()),
                    },
                ],
            })
        }
        async fn resume_agent_session(
            &self,
            _thread_id: &str,
            session_id: &str,
            _cwd: Option<&str>,
            _title: Option<&str>,
        ) -> io::Result<HydratedThread> {
            self.calls
                .lock()
                .unwrap()
                .push(format!("resume_agent_session:{session_id}"));
            let reuse = *self.resume_reuses_thread.lock().unwrap();
            let id = if reuse {
                "t-1".to_string()
            } else {
                "t-resumed-new".to_string()
            };
            Ok(HydratedThread {
                id,
                title: if reuse {
                    "Reused Chat".to_string()
                } else {
                    "New Thread Chat".to_string()
                },
                custom_name: None,
                agent_provider: Some("agy".to_string()),
                turns: vec![
                    HydratedTurn {
                        id: format!("turn-u-{session_id}"),
                        role: "user".to_string(),
                        content: format!("Prompt in {session_id}"),
                    },
                    HydratedTurn {
                        id: format!("turn-a-{session_id}"),
                        role: "assistant".to_string(),
                        content: format!("Reply in {session_id}"),
                    },
                ],
                ..HydratedThread::default()
            })
        }
    }

    let meta_gate = Arc::new(Notify::new());
    let engine = Arc::new(ResumeAndEagerEngine {
        meta_gate: Arc::clone(&meta_gate),
        calls: Mutex::new(Vec::new()),
        resume_reuses_thread: Mutex::new(true),
    });
    let engine_dyn: Arc<dyn TuiEnginePort> = engine.clone();
    let mut terminal = Terminal::new(TestBackend::new(120, 28)).unwrap();
    let (key_tx, key_rx) = mpsc::unbounded_channel();

    let handle = tokio::spawn(async move {
        run_with_engine_events(&mut terminal, App::new(), engine_dyn, key_rx).await?;
        Ok::<_, io::Error>(terminal)
    });

    // Startup does NOT block on thread_metadata when apply_hydrated_session populated thread_meta,
    // AND eagerly hydrates agent_options for t-1!
    wait_for("eager agent_options for t-1 while meta gated", || {
        let calls = engine.calls.lock().unwrap();
        calls.contains(&"agent_options:t-1".to_string())
            && calls.contains(&"thread_metadata".to_string())
    })
    .await;

    // Unblock metadata refresh
    meta_gate.notify_waiters();
    tokio::time::sleep(Duration::from_millis(30)).await;

    // 1. Typing '/' immediately displays hydrated /cmd-t-1
    key_tx
        .send(Event::Key(key(KeyCode::Char('/'))))
        .unwrap();
    tokio::time::sleep(Duration::from_millis(30)).await;
    key_tx.send(Event::Key(key(KeyCode::Esc))).unwrap();
    key_tx.send(Event::Key(key(KeyCode::Backspace))).unwrap();

    // 2. Open /:resume, select first session (reused thread t-1), press Enter -> replays turns
    for ch in "/:resume".chars() {
        key_tx.send(Event::Key(key(KeyCode::Char(ch)))).unwrap();
    }
    key_tx.send(Event::Key(key(KeyCode::Enter))).unwrap();
    wait_for("list_agent_sessions called", || {
        engine
            .calls
            .lock()
            .unwrap()
            .contains(&"list_agent_sessions:t-1".to_string())
    })
    .await;
    tokio::time::sleep(Duration::from_millis(40)).await;
    key_tx.send(Event::Key(key(KeyCode::Enter))).unwrap();
    wait_for("resume s-reused called", || {
        engine
            .calls
            .lock()
            .unwrap()
            .contains(&"resume_agent_session:s-reused".to_string())
    })
    .await;
    tokio::time::sleep(Duration::from_millis(40)).await;

    // Switch to t-2 via Shift+Down -> eagerly hydrates agent_options:t-2
    key_tx
        .send(Event::Key(KeyEvent::new(
            KeyCode::Down,
            KeyModifiers::SHIFT,
        )))
        .unwrap();
    wait_for("eager agent_options for t-2 on switch", || {
        engine
            .calls
            .lock()
            .unwrap()
            .contains(&"agent_options:t-2".to_string())
    })
    .await;
    tokio::time::sleep(Duration::from_millis(30)).await;

    // 3. Open /:resume again, resume into newly created thread t-resumed-new -> switches & hydrates
    *engine.resume_reuses_thread.lock().unwrap() = false;
    for ch in "/:resume".chars() {
        key_tx.send(Event::Key(key(KeyCode::Char(ch)))).unwrap();
    }
    key_tx.send(Event::Key(key(KeyCode::Enter))).unwrap();
    wait_for("second list_agent_sessions called", || {
        engine
            .calls
            .lock()
            .unwrap()
            .contains(&"list_agent_sessions:t-2".to_string())
    })
    .await;
    tokio::time::sleep(Duration::from_millis(40)).await;
    key_tx.send(Event::Key(key(KeyCode::Down))).unwrap();
    key_tx.send(Event::Key(key(KeyCode::Enter))).unwrap();
    wait_for("resume s-new and eager options for t-resumed-new", || {
        let calls = engine.calls.lock().unwrap();
        calls.contains(&"resume_agent_session:s-new".to_string())
            && calls.contains(&"agent_options:t-resumed-new".to_string())
    })
    .await;
    tokio::time::sleep(Duration::from_millis(40)).await;

    drop(key_tx);
    let terminal = timeout(Duration::from_secs(3), handle)
        .await
        .expect("runner exit")
        .unwrap()
        .unwrap();
    let screen = render_screen(&terminal);
    assert!(
        screen.contains("Prompt in s-new") && screen.contains("Reply in s-new"),
        "Resumed turns must render immediately:\n{screen}"
    );
}
