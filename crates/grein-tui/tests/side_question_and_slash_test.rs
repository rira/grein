use std::io;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use grein_core::ThreadKind;
use grein_tui::app::{ActiveModal, App, AppAction, FocusedPane, UnreadBadge};
use grein_tui::clipboard::ClipboardPort;
use grein_tui::engine_port::{
    AgentOptionsSnapshot, AgentProviderInfo, AgentSlashCommand, HydratedSession, HydratedThread,
    SideQuestionContextMode, SideQuestionDispatchResult, ThreadMeta, TuiEngineEvent, TuiEnginePort,
};
use grein_tui::runner::{
    apply_engine_event, apply_hydrated_session, draw_frame_mut, run_with_engine_events,
};
use ratatui::backend::TestBackend;
use ratatui::Terminal;
use tokio::sync::mpsc;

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

fn setup_app() -> App {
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
                    title: "Background".to_string(),
                    custom_name: None,
                    agent_provider: Some("agy".to_string()),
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
                    ..ThreadMeta::default()
                },
                ThreadMeta {
                    thread_id: "t-2".to_string(),
                    kind: ThreadKind::Agent,
                    cwd: Some("/repos/grein".to_string()),
                    ..ThreadMeta::default()
                },
            ],
        },
    );
    app.set_focus(FocusedPane::Composer);
    app.pending_actions.clear();
    app
}

#[derive(Default)]
struct MemoryClipboard(Mutex<String>);

impl ClipboardPort for MemoryClipboard {
    fn copy(&self, text: &str) -> Result<String, String> {
        *self.0.lock().unwrap() = text.to_string();
        Ok("memory".to_string())
    }
    fn read_clipboard(&self) -> Result<String, String> {
        Ok(self.0.lock().unwrap().clone())
    }
    fn read_primary(&self) -> Result<String, String> {
        Ok(String::new())
    }
}

#[test]
fn btw_and_ask_open_side_question_modal_stream_followup_copy_and_close() {
    let mut app = setup_app();
    let clip = Arc::new(MemoryClipboard::default());
    app.services.clipboard = clip.clone();

    // 1. /:btw <question> opens modal and immediately dispatches SubmitSideQuestion
    app.submit_composer_prompt("/:btw why is sky blue?");
    assert_eq!(app.top_modal(), Some(ActiveModal::SideQuestion));
    assert!(app.thread_store.active_transcript_md.is_empty());

    let action = app.pending_actions.pop_front().expect("submit action");
    let qid1 = match action {
        AppAction::SubmitSideQuestion {
            thread_id,
            question_id,
            prompt,
            context_mode,
            acp_session_id,
        } => {
            assert_eq!(thread_id.as_deref(), Some("t-1"));
            assert_eq!(prompt, "why is sky blue?");
            assert_eq!(context_mode, SideQuestionContextMode::Btw);
            assert_eq!(acp_session_id, None);
            question_id
        }
        other => panic!("expected SubmitSideQuestion, got {other:?}"),
    };
    assert!(app.pending_actions.is_empty());

    // Stream thought + answer chunks and completion
    apply_engine_event(
        &mut app,
        TuiEngineEvent::SideQuestionChunk {
            question_id: qid1.clone(),
            text: "thinking".to_string(),
            thought: true,
        },
    );
    apply_engine_event(
        &mut app,
        TuiEngineEvent::SideQuestionChunk {
            question_id: qid1.clone(),
            text: "**Rayleigh** ".to_string(),
            thought: false,
        },
    );
    apply_engine_event(
        &mut app,
        TuiEngineEvent::SideQuestionCompleted {
            question_id: qid1,
            acp_session_id: "acp-fork-1".to_string(),
            answer: "**Rayleigh** scattering.".to_string(),
            context_mode: SideQuestionContextMode::Btw,
        },
    );

    let mut terminal = Terminal::new(TestBackend::new(100, 26)).unwrap();
    draw_frame_mut(&mut terminal, &mut app).unwrap();
    let screen = render_screen(&terminal);
    assert!(screen.contains("/:btw [thread context]"), "{screen}");
    assert!(screen.contains("Rayleigh scattering."), "{screen}");

    // 2. Follow-up inside open modal reuses acp_session_id
    type_str(&mut app, "and sunset?");
    app.handle_key_event(key(KeyCode::Enter));
    match app.pending_actions.pop_front() {
        Some(AppAction::SubmitSideQuestion {
            prompt,
            acp_session_id,
            ..
        }) => {
            assert_eq!(prompt, "and sunset?");
            assert_eq!(acp_session_id.as_deref(), Some("acp-fork-1"));
        }
        other => panic!("expected follow-up SubmitSideQuestion, got {other:?}"),
    }

    // 3. Ctrl+Y copies latest answer
    app.handle_key_event(ctrl('y'));
    assert_eq!(clip.read_clipboard().unwrap(), "**Rayleigh** scattering.");
    assert_eq!(
        app.interaction.last_copied_text.as_deref(),
        Some("**Rayleigh** scattering.")
    );

    // 4. Esc closes modal and dispatches CloseSideQuestion
    app.handle_key_event(key(KeyCode::Esc));
    assert_eq!(app.top_modal(), None);
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::CloseSideQuestion {
            thread_id: Some("t-1".to_string()),
            acp_session_id: "acp-fork-1".to_string(),
        })
    );

    // 5. Bare /:ask opens modal ready for input
    app.submit_composer_prompt("/:ask");
    assert_eq!(app.top_modal(), Some(ActiveModal::SideQuestion));
    let sq = app.side_question().expect("modal open");
    assert_eq!(sq.context_mode, SideQuestionContextMode::Ask);
    assert_eq!(sq.mode_badge(), "/:ask [fresh]");
    assert!(sq.exchanges.is_empty());
    app.handle_key_event(key(KeyCode::Esc));
    assert_eq!(app.top_modal(), None);

    // 6. Bare /btw and /ask forward directly to ACP agent without opening SideQuestionModal
    for bare in ["/btw why is sky blue?", "/ask hello"] {
        app.thread_store
            .thread_statuses
            .insert("t-1".to_string(), "idle".to_string());
        app.pending_actions.clear();
        app.submit_composer_prompt(bare);
        assert_eq!(
            app.top_modal(),
            None,
            "{bare} must not open SideQuestionModal"
        );
        assert_eq!(
            app.pending_actions.pop_front(),
            Some(AppAction::SendPrompt {
                thread_id: "t-1".to_string(),
                prompt: bare.to_string(),
            })
        );
    }
}

#[test]
fn side_question_modal_inserts_option_symbols_and_preserves_alt_shortcuts() {
    let mut app = setup_app();
    let clip = Arc::new(MemoryClipboard::default());
    app.services.clipboard = clip.clone();

    app.submit_composer_prompt("/:btw initial");
    let qid = match app.pending_actions.pop_front() {
        Some(AppAction::SubmitSideQuestion { question_id, .. }) => question_id,
        other => panic!("expected SubmitSideQuestion, got {other:?}"),
    };
    apply_engine_event(
        &mut app,
        TuiEngineEvent::SideQuestionCompleted {
            question_id: qid,
            acp_session_id: "acp-opt-1".to_string(),
            answer: "copied answer".to_string(),
            context_mode: SideQuestionContextMode::Btw,
        },
    );

    for ch in ['@', '$', '|', '[', ']', '{', '}', '\\', '~', '£', '€'] {
        assert!(app.handle_key_event(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::ALT)));
    }
    assert_eq!(
        app.side_question().expect("modal").input.buffer,
        "@$|[]{}\\~£€"
    );

    for ch in ['2', 'g', 'k', 'b', 'f', 'd', ' '] {
        app.handle_key_event(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::ALT));
    }
    assert_eq!(
        app.side_question().expect("modal").input.buffer,
        "@$|[]{}\\~£€"
    );

    // Alt+c still copies latest answer instead of inserting 'c'
    app.handle_key_event(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::ALT));
    assert_eq!(clip.read_clipboard().unwrap(), "copied answer");
    assert_eq!(
        app.side_question().expect("modal").input.buffer,
        "@$|[]{}\\~£€"
    );
}

#[tokio::test]
async fn runner_dispatches_side_question_and_closes_ephemeral_session() {
    struct SideQuestionMockEngine {
        events_tx: mpsc::UnboundedSender<TuiEngineEvent>,
        events_rx: Mutex<Option<mpsc::UnboundedReceiver<TuiEngineEvent>>>,
        closed: Mutex<Vec<String>>,
    }

    #[async_trait::async_trait]
    impl TuiEnginePort for SideQuestionMockEngine {
        async fn hydrate_session(&self) -> io::Result<HydratedSession> {
            Ok(HydratedSession {
                active_thread_id: "t-1".into(),
                threads: vec![HydratedThread {
                    id: "t-1".into(),
                    title: "Main".into(),
                    custom_name: None,
                    agent_provider: Some("agy".into()),
                    turns: vec![],
                    ..HydratedThread::default()
                }],
            })
        }
        async fn send_turn(&self, _thread_id: &str, _prompt: &str) -> io::Result<()> {
            Ok(())
        }
        async fn fork_thread(&self, _thread_id: &str, _anchor_id: &str) -> io::Result<String> {
            Ok("t-f".into())
        }
        async fn merge_thread(&self, _source_id: &str, _target_id: &str) -> io::Result<()> {
            Ok(())
        }
        async fn resolve_permission(&self, _request_id: &str, _approved: bool) -> io::Result<()> {
            Ok(())
        }
        async fn subscribe_events(&self) -> io::Result<mpsc::UnboundedReceiver<TuiEngineEvent>> {
            Ok(self.events_rx.lock().unwrap().take().unwrap())
        }
        async fn submit_side_question(
            &self,
            _thread_id: Option<&str>,
            question_id: Option<&str>,
            prompt: &str,
            mode: SideQuestionContextMode,
            _acp_session_id: Option<&str>,
        ) -> io::Result<SideQuestionDispatchResult> {
            let qid = question_id.unwrap_or("sq-1").to_string();
            let _ = self.events_tx.send(TuiEngineEvent::SideQuestionCompleted {
                question_id: qid.clone(),
                acp_session_id: "acp-sq-99".into(),
                answer: format!("reply:{prompt}"),
                context_mode: mode,
            });
            Ok(SideQuestionDispatchResult {
                question_id: qid,
                acp_session_id: "acp-sq-99".into(),
            })
        }
        async fn close_side_question(
            &self,
            _thread_id: Option<&str>,
            acp_session_id: &str,
        ) -> io::Result<()> {
            self.closed.lock().unwrap().push(acp_session_id.to_string());
            Ok(())
        }
    }

    let (ev_tx, ev_rx) = mpsc::unbounded_channel();
    let engine = Arc::new(SideQuestionMockEngine {
        events_tx: ev_tx,
        events_rx: Mutex::new(Some(ev_rx)),
        closed: Mutex::new(Vec::new()),
    });
    let (key_tx, key_rx) = mpsc::unbounded_channel();
    let mut terminal = Terminal::new(TestBackend::new(100, 24)).unwrap();

    for ch in "/:ask hello".chars() {
        key_tx
            .send(crossterm::event::Event::Key(key(KeyCode::Char(ch))))
            .unwrap();
    }
    key_tx
        .send(crossterm::event::Event::Key(key(KeyCode::Enter)))
        .unwrap();

    let engine_clone = Arc::clone(&engine);
    let handle = tokio::spawn(async move {
        let app = App::new();
        run_with_engine_events(&mut terminal, app, engine_clone, key_rx).await
    });

    tokio::time::sleep(Duration::from_millis(120)).await;
    key_tx
        .send(crossterm::event::Event::Key(key(KeyCode::Esc)))
        .unwrap();
    tokio::time::sleep(Duration::from_millis(80)).await;
    drop(key_tx);

    tokio::time::timeout(Duration::from_secs(2), handle)
        .await
        .expect("runner exit")
        .expect("join")
        .expect("ok");
    assert_eq!(
        *engine.closed.lock().unwrap(),
        vec!["acp-sq-99".to_string()]
    );
}

#[test]
fn slash_popup_enter_does_not_hijack_to_colon_or_wrong_substring_and_renders_arg_hint() {
    let mut app = setup_app();
    apply_engine_event(
        &mut app,
        TuiEngineEvent::AgentCommandsUpdated {
            thread_id: "t-1".to_string(),
            commands: vec![
                AgentSlashCommand {
                    name: "review".to_string(),
                    description: "Review git diff".to_string(),
                    arg_hint: Some("[base]".to_string()),
                },
                AgentSlashCommand {
                    name: "compact-all".to_string(),
                    description: "Compact everything".to_string(),
                    arg_hint: None,
                },
                AgentSlashCommand {
                    name: "compact-fast".to_string(),
                    description: "Compact quickly".to_string(),
                    arg_hint: None,
                },
            ],
        },
    );

    // 1. arg_hint from ACP input.hint is surfaced in popup render
    type_str(&mut app, "/rev");
    let mut terminal = Terminal::new(TestBackend::new(100, 24)).unwrap();
    draw_frame_mut(&mut terminal, &mut app).unwrap();
    let popup = render_screen(&terminal);
    assert!(popup.contains("/review [base]"), "{popup}");

    // 2. Typing substring "/view" (matches /review by substring, not prefix) + Enter submits "/view"
    app.composer.input_buffer.clear();
    app.composer.cursor_position = 0;
    app.pending_actions.clear();
    type_str(&mut app, "/view");
    app.handle_key_event(key(KeyCode::Enter));
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::SendPrompt {
            thread_id: "t-1".to_string(),
            prompt: "/view".to_string(),
        })
    );

    // 3. Typing "/them" (no `/` match, falls back to /:theme guidance) + Enter sends "/them"
    app.thread_store
        .thread_statuses
        .insert("t-1".to_string(), "idle".to_string());
    app.pending_actions.clear();
    type_str(&mut app, "/them");
    assert!(app
        .slash_popup_candidates()
        .iter()
        .any(|c| c.command == "/:theme"));
    app.handle_key_event(key(KeyCode::Enter));
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::SendPrompt {
            thread_id: "t-1".to_string(),
            prompt: "/them".to_string(),
        })
    );

    // 4. Typing "/compact" with multiple prefix matches (/compact-all, /compact-fast) + Enter sends "/compact"
    app.thread_store
        .thread_statuses
        .insert("t-1".to_string(), "idle".to_string());
    app.pending_actions.clear();
    type_str(&mut app, "/compact");
    app.handle_key_event(key(KeyCode::Enter));
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::SendPrompt {
            thread_id: "t-1".to_string(),
            prompt: "/compact".to_string(),
        })
    );

    // 5. Navigating with Down + Enter DOES select highlighted item (/compact-fast)
    app.thread_store
        .thread_statuses
        .insert("t-1".to_string(), "idle".to_string());
    app.pending_actions.clear();
    type_str(&mut app, "/compact");
    app.handle_key_event(key(KeyCode::Down));
    app.handle_key_event(key(KeyCode::Enter));
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::SendPrompt {
            thread_id: "t-1".to_string(),
            prompt: "/compact-fast".to_string(),
        })
    );
}

#[test]
fn empty_slash_turn_surfaces_notice_and_thread_error_routes_to_matching_thread() {
    let mut app = setup_app();

    // 1. Forwarded /unknown completing empty turn surfaces brief notice
    app.submit_composer_prompt("/unknown");
    apply_engine_event(
        &mut app,
        TuiEngineEvent::TurnCompleted {
            thread_id: "t-1".to_string(),
            billed_tokens: None,
        },
    );
    assert!(
        app.interaction
            .status_notice
            .as_deref()
            .is_some_and(|n| n.contains("/unknown")),
        "expected empty slash turn notice, got {:?}",
        app.interaction.status_notice
    );

    // 2. Cancelled slash turn does NOT surface empty-turn warning
    app.submit_composer_prompt("/unknown");
    app.thread_store
        .cancelling_threads
        .insert("t-1".to_string(), "/unknown".to_string());
    app.interaction.status_notice = Some("Cancelling [t-1]: \"/unknown\"".to_string());
    apply_engine_event(
        &mut app,
        TuiEngineEvent::TurnCompleted {
            thread_id: "t-1".to_string(),
            billed_tokens: None,
        },
    );
    assert!(!app.thread_store.cancelling_threads.contains_key("t-1"));
    assert!(!app
        .interaction
        .status_notice
        .as_deref()
        .is_some_and(|n| n.contains("completed with no output")));

    app.submit_composer_prompt("/unknown");
    app.thread_store
        .cancelling_threads
        .insert("t-1".to_string(), "/unknown".to_string());
    apply_engine_event(
        &mut app,
        TuiEngineEvent::TurnCancelled {
            thread_id: "t-1".to_string(),
            stop_reason: Some("cancelled".to_string()),
            billed_tokens: None,
        },
    );
    assert!(!app.thread_store.cancelling_threads.contains_key("t-1"));
    assert!(!app
        .interaction
        .status_notice
        .as_deref()
        .is_some_and(|n| n.contains("completed with no output")));

    // 3. ThreadError for background thread t-2 does NOT corrupt active thread t-1
    app.interaction.status_notice = None;
    app.thread_store
        .thread_statuses
        .insert("t-1".to_string(), "idle".to_string());
    apply_engine_event(
        &mut app,
        TuiEngineEvent::ThreadError {
            thread_id: "t-2".to_string(),
            message: "background crash".to_string(),
        },
    );
    assert_eq!(
        app.thread_store
            .thread_statuses
            .get("t-1")
            .map(String::as_str),
        Some("idle")
    );
    assert_eq!(
        app.thread_store
            .thread_statuses
            .get("t-2")
            .map(String::as_str),
        Some("error")
    );
    assert_eq!(
        app.effective_unread_badge("t-2"),
        Some(UnreadBadge::Attention)
    );
    assert!(app.interaction.status_notice.is_none());
    assert!(app
        .thread_store
        .thread_transcripts
        .get("t-2")
        .is_some_and(|t| t.contains("background crash")));
}

#[tokio::test]
async fn runner_recovers_transient_agent_options_error_and_rehydrates_on_provider_switch() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct SwitchSkillMockEngine {
        events_tx: mpsc::UnboundedSender<TuiEngineEvent>,
        events_rx: Mutex<Option<mpsc::UnboundedReceiver<TuiEngineEvent>>>,
        provider: Mutex<String>,
        options_calls: AtomicUsize,
    }

    #[async_trait::async_trait]
    impl TuiEnginePort for SwitchSkillMockEngine {
        async fn hydrate_session(&self) -> io::Result<HydratedSession> {
            Ok(HydratedSession {
                active_thread_id: "t-1".into(),
                threads: vec![HydratedThread {
                    id: "t-1".into(),
                    title: "Main".into(),
                    custom_name: None,
                    agent_provider: Some("agy".into()),
                    turns: vec![],
                    ..HydratedThread::default()
                }],
            })
        }
        async fn send_turn(&self, _thread_id: &str, _prompt: &str) -> io::Result<()> {
            Ok(())
        }
        async fn fork_thread(&self, _thread_id: &str, _anchor_id: &str) -> io::Result<String> {
            Ok("t-f".into())
        }
        async fn merge_thread(&self, _source_id: &str, _target_id: &str) -> io::Result<()> {
            Ok(())
        }
        async fn resolve_permission(&self, _request_id: &str, _approved: bool) -> io::Result<()> {
            Ok(())
        }
        async fn subscribe_events(&self) -> io::Result<mpsc::UnboundedReceiver<TuiEngineEvent>> {
            Ok(self.events_rx.lock().unwrap().take().unwrap())
        }
        async fn list_agent_providers(&self) -> io::Result<Vec<AgentProviderInfo>> {
            Ok(vec![
                AgentProviderInfo {
                    id: "agy".into(),
                    plugin_id: "agent.agy".into(),
                    display_name: "Antigravity".into(),
                    kind: "agy".into(),
                    available: true,
                    executable: Some("/bin/agy".into()),
                    is_default: true,
                    install_hint: None,
                },
                AgentProviderInfo {
                    id: "claude".into(),
                    plugin_id: "agent.claude".into(),
                    display_name: "Claude".into(),
                    kind: "claude".into(),
                    available: true,
                    executable: Some("/bin/claude".into()),
                    is_default: false,
                    install_hint: None,
                },
            ])
        }
        async fn switch_thread_provider(
            &self,
            thread_id: &str,
            provider: &str,
        ) -> io::Result<String> {
            *self.provider.lock().unwrap() = provider.to_string();
            let _ = self.events_tx.send(TuiEngineEvent::AgentCommandsUpdated {
                thread_id: thread_id.to_string(),
                commands: Vec::new(),
            });
            Ok(provider.to_string())
        }
        async fn agent_options(&self, thread_id: &str) -> io::Result<AgentOptionsSnapshot> {
            let n = self.options_calls.fetch_add(1, Ordering::SeqCst);
            if n == 0 {
                return Err(io::Error::other("transient startup error"));
            }
            let prov = self.provider.lock().unwrap().clone();
            let cmd = if prov == "claude" {
                AgentSlashCommand {
                    name: "claude-cmd".into(),
                    description: "[cmd] Claude discovered".into(),
                    arg_hint: None,
                }
            } else {
                AgentSlashCommand {
                    name: "agy-skill".into(),
                    description: "[skill] Agy discovered".into(),
                    arg_hint: None,
                }
            };
            Ok(AgentOptionsSnapshot {
                thread_id: thread_id.to_string(),
                config_options: Vec::new(),
                available_commands: vec![cmd],
            })
        }
    }

    let (ev_tx, ev_rx) = mpsc::unbounded_channel();
    let engine = Arc::new(SwitchSkillMockEngine {
        events_tx: ev_tx,
        events_rx: Mutex::new(Some(ev_rx)),
        provider: Mutex::new("agy".into()),
        options_calls: AtomicUsize::new(0),
    });
    let (key_tx, key_rx) = mpsc::unbounded_channel();
    let mut terminal = Terminal::new(TestBackend::new(100, 24)).unwrap();

    let engine_clone = Arc::clone(&engine);
    let handle = tokio::spawn(async move {
        let app = App::new();
        run_with_engine_events(&mut terminal, app, engine_clone, key_rx)
            .await
            .map(|_| terminal)
    });

    // Wait for transient Err on call 0 and automatic retry after 100ms backoff
    tokio::time::sleep(Duration::from_millis(260)).await;
    assert!(
        engine.options_calls.load(Ordering::SeqCst) >= 2,
        "transient Err must allow retry"
    );

    // Switch provider via /:agent picker -> Down -> 's' -> clears requested_agent_options and re-hydrates claude-cmd
    for ch in "/:agent".chars() {
        key_tx
            .send(crossterm::event::Event::Key(key(KeyCode::Char(ch))))
            .unwrap();
    }
    key_tx
        .send(crossterm::event::Event::Key(key(KeyCode::Enter)))
        .unwrap();
    tokio::time::sleep(Duration::from_millis(60)).await;
    key_tx
        .send(crossterm::event::Event::Key(key(KeyCode::Down)))
        .unwrap();
    key_tx
        .send(crossterm::event::Event::Key(key(KeyCode::Char('s'))))
        .unwrap();
    tokio::time::sleep(Duration::from_millis(180)).await;

    // Type "/cl" to render slash popup + inline ghost text for /claude-cmd
    for ch in "/cl".chars() {
        key_tx
            .send(crossterm::event::Event::Key(key(KeyCode::Char(ch))))
            .unwrap();
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
    drop(key_tx);

    let terminal = tokio::time::timeout(Duration::from_secs(2), handle)
        .await
        .expect("runner exit")
        .expect("join")
        .expect("ok");
    let screen = render_screen(&terminal);
    assert!(
        screen.contains("/claude-cmd"),
        "expected /claude-cmd in popup/ghost text:\n{screen}"
    );
    assert!(
        screen.contains("[cmd] Claude discovered"),
        "expected discovered description in popup:\n{screen}"
    );
}

#[test]
fn discovered_skills_appear_in_slash_popup_and_agent_slash_ghost_text() {
    let mut app = setup_app();
    apply_engine_event(
        &mut app,
        TuiEngineEvent::AgentCommandsUpdated {
            thread_id: "t-1".to_string(),
            commands: vec![AgentSlashCommand {
                name: "two-tier-arch".to_string(),
                description: "[skill] Two-tier architecture".to_string(),
                arg_hint: None,
            }],
        },
    );
    type_str(&mut app, "/two");
    let popup = app.slash_popup_candidates();
    assert!(popup.iter().any(|c| c.command == "/two-tier-arch"));
    let ghost = app
        .composer
        .composer_completion
        .as_ref()
        .and_then(|c| c.active())
        .map(|s| s.full_text.as_str());
    assert_eq!(ghost, Some("/two-tier-arch"));
}
