// Requires Wave 1 contract merge:
// Targets shared DTOs (`QueuedTurnSummary`, `EnqueueTurnResult`, `RemovedQueuedTurn`),
// `EngineStreamEvent::{UserTurnStarted, TurnQueueUpdated, ThreadTranscriptUpdated}`, and
// `TuiEnginePort::{enqueue_thread_turn, edit_queued_turn, remove_queued_turn, resume_turn_queue, steer_thread_turn}`.

use std::io;
use std::sync::{Arc, Mutex};

use crossterm::event::{
    Event, KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use grein_core::ThreadKind;
use grein_tui::app::{App, AppAction, FocusedPane};
use grein_tui::engine_port::{
    EnqueueTurnResult, HydratedSession, HydratedThread, HydratedTurn, QueuedTurnSummary,
    RemovedQueuedTurn, ThreadMeta, TuiEngineEvent, TuiEnginePort,
};
use grein_tui::runner::{apply_engine_event, apply_hydrated_session, draw_frame_mut};
use ratatui::backend::TestBackend;
use ratatui::Terminal;
use tokio::sync::mpsc;

fn key(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
    KeyEvent::new(code, modifiers)
}

fn type_str(app: &mut App, text: &str) {
    for ch in text.chars() {
        app.handle_key_event(key(KeyCode::Char(ch), KeyModifiers::NONE));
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

fn find_row_col(screen: &str, needle: &str) -> Option<(u16, u16)> {
    for (row_idx, line) in screen.lines().enumerate() {
        if let Some(byte_col) = line.find(needle) {
            let col = line[..byte_col].chars().count() as u16;
            return Some((col, row_idx as u16));
        }
    }
    None
}

fn build_agent_app() -> App {
    let mut app = App::new();
    apply_hydrated_session(
        &mut app,
        &HydratedSession {
            active_thread_id: "a1".to_string(),
            threads: vec![HydratedThread {
                id: "a1".to_string(),
                title: "Agent One".to_string(),
                custom_name: None,
                agent_provider: Some("agy".to_string()),
                turns: Vec::new(),
                ..HydratedThread::default()
            }],
        },
    );
    apply_engine_event(
        &mut app,
        TuiEngineEvent::ThreadMetadataUpdated {
            meta: vec![ThreadMeta {
                thread_id: "a1".to_string(),
                kind: ThreadKind::Agent,
                cwd: Some("/repos/grein".to_string()),
                agent_provider: Some("agy".to_string()),
                ..ThreadMeta::default()
            }],
        },
    );
    app.set_focus(FocusedPane::Composer);
    app.pending_actions.clear();
    app
}

fn make_queued_item(queue_id: &str, content: &str) -> QueuedTurnSummary {
    QueuedTurnSummary {
        queue_id: queue_id.to_string(),
        content: content.to_string(),
        attachment_count: 0,
        created_at_ms: 0,
    }
}

#[test]
fn queued_strip_renders_above_composer_without_interleaving_active_transcript() {
    let mut app = build_agent_app();
    let mut terminal = Terminal::new(TestBackend::new(110, 30)).unwrap();

    apply_engine_event(
        &mut app,
        TuiEngineEvent::ThreadStatusChanged {
            thread_id: "a1".to_string(),
            status: "streaming".to_string(),
        },
    );
    apply_engine_event(
        &mut app,
        TuiEngineEvent::UserTurnStarted {
            thread_id: "a1".to_string(),
            queue_id: None,
            user_node_id: "u-1".to_string(),
            content: "Active request".to_string(),
            attachment_count: 0,
        },
    );
    apply_engine_event(
        &mut app,
        TuiEngineEvent::StreamChunk {
            thread_id: "a1".to_string(),
            content: "Working on active response...".to_string(),
        },
    );
    apply_engine_event(
        &mut app,
        TuiEngineEvent::TurnQueueUpdated {
            thread_id: "a1".to_string(),
            queued: vec![
                make_queued_item("q-1", "Check unit tests"),
                make_queued_item("q-2", "Update docs"),
            ],
            paused: false,
        },
    );

    draw_frame_mut(&mut terminal, &mut app).unwrap();
    let screen = render_screen(&terminal);

    let active_row = find_row_col(&screen, "Working on active response...")
        .expect("active transcript response must be visible")
        .1;
    let q1_row = find_row_col(&screen, "Check unit tests")
        .expect("first queued item must render in Queued Strip")
        .1;
    let q2_row = find_row_col(&screen, "Update docs")
        .expect("second queued item must render in Queued Strip")
        .1;
    let composer_row = find_row_col(&screen, "│ᛇ ")
        .expect("Composer prompt gutter must render below Queued Strip")
        .1;

    assert!(
        active_row < q1_row && q1_row < q2_row && q2_row < composer_row,
        "Queued Strip must render between active transcript and Composer:\n{screen}"
    );
    assert!(
        !app.thread_store
            .active_transcript_md
            .contains("Check unit tests")
            && !app
                .thread_store
                .active_transcript_md
                .contains("Update docs"),
        "queued prompts must NOT interleave into active transcript markdown"
    );
}

#[test]
fn enter_queues_when_busy_ctrl_enter_steers_and_shift_ctrl_j_alt_insert_newlines() {
    let mut app = build_agent_app();
    apply_engine_event(
        &mut app,
        TuiEngineEvent::ThreadStatusChanged {
            thread_id: "a1".to_string(),
            status: "streaming".to_string(),
        },
    );
    app.pending_actions.clear();

    // 1. Enter while busy queues without cancelling active turn.
    type_str(&mut app, "follow up queued");
    assert!(app.handle_key_event(key(KeyCode::Enter, KeyModifiers::NONE)));
    assert!(app.composer_input().is_empty());
    let actions: Vec<AppAction> = app.pending_actions.drain(..).collect();
    assert!(
        !actions
            .iter()
            .any(|a| matches!(a, AppAction::CancelTurn { .. })),
        "Enter while busy must queue instead of cancelling: {actions:?}"
    );
    assert!(
        actions.iter().any(|a| matches!(
            a,
            AppAction::EnqueuePrompt { thread_id, prompt, .. }
                if thread_id == "a1" && prompt == "follow up queued"
        )),
        "expected EnqueuePrompt action, got: {actions:?}"
    );

    // 2. Ctrl+Enter steers by cancelling current turn and dispatching immediately.
    type_str(&mut app, "urgent steer");
    assert!(app.handle_key_event(key(KeyCode::Enter, KeyModifiers::CONTROL)));
    assert!(app.composer_input().is_empty());
    let steer_actions: Vec<AppAction> = app.pending_actions.drain(..).collect();
    assert!(
        steer_actions.iter().any(|a| matches!(
            a,
            AppAction::SteerPrompt { thread_id, prompt, .. }
                if thread_id == "a1" && prompt == "urgent steer"
        )),
        "expected SteerPrompt action on Ctrl+Enter, got: {steer_actions:?}"
    );

    // 3. Shift+Enter, Ctrl+J, Alt+Enter still insert newlines without submitting.
    type_str(&mut app, "line1");
    assert!(app.handle_key_event(key(KeyCode::Enter, KeyModifiers::SHIFT)));
    type_str(&mut app, "line2");
    assert!(app.handle_key_event(key(KeyCode::Char('j'), KeyModifiers::CONTROL)));
    type_str(&mut app, "line3");
    assert!(app.handle_key_event(key(KeyCode::Enter, KeyModifiers::ALT)));
    type_str(&mut app, "line4");
    assert_eq!(app.composer_input(), "line1\nline2\nline3\nline4");
    assert!(app.pending_actions.is_empty());
}

#[test]
fn up_on_empty_composer_pops_latest_and_clicking_strip_recalls_clicked_item() {
    let mut app = build_agent_app();
    let mut terminal = Terminal::new(TestBackend::new(110, 30)).unwrap();

    apply_engine_event(
        &mut app,
        TuiEngineEvent::ThreadStatusChanged {
            thread_id: "a1".to_string(),
            status: "streaming".to_string(),
        },
    );
    apply_engine_event(
        &mut app,
        TuiEngineEvent::TurnQueueUpdated {
            thread_id: "a1".to_string(),
            queued: vec![
                make_queued_item("q-1", "first queued prompt"),
                make_queued_item("q-2", "second queued prompt"),
            ],
            paused: false,
        },
    );
    app.pending_actions.clear();

    assert!(app.composer_input().is_empty());
    assert!(app.handle_key_event(key(KeyCode::Up, KeyModifiers::NONE)));
    assert_eq!(
        app.composer
            .editing_queued
            .as_ref()
            .map(|e| (e.thread_id.as_str(), e.queue_id.as_str())),
        Some(("a1", "q-2"))
    );
    assert_eq!(app.composer_input(), "second queued prompt");
    assert!(app.pending_actions.is_empty());

    assert!(app.handle_key_event(key(KeyCode::Esc, KeyModifiers::NONE)));
    assert!(app.composer.editing_queued.is_none());
    assert!(app.composer_input().is_empty());
    assert_eq!(
        app.thread_store.thread_queued_turns.get("a1").map(Vec::len),
        Some(2)
    );

    draw_frame_mut(&mut terminal, &mut app).unwrap();
    let screen = render_screen(&terminal);
    let (click_col, click_row) = find_row_col(&screen, "first queued prompt")
        .expect("first queued prompt must be rendered in Queued Strip");
    assert!(app.handle_mouse_event(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: click_col,
        row: click_row,
        modifiers: KeyModifiers::NONE,
    }));
    assert_eq!(
        app.composer
            .editing_queued
            .as_ref()
            .map(|e| (e.thread_id.as_str(), e.queue_id.as_str())),
        Some(("a1", "q-1"))
    );
    assert_eq!(app.composer_input(), "first queued prompt");
    assert!(app.pending_actions.is_empty());
}

#[test]
fn ctrl_c_pauses_queue_and_slash_resume_queue_or_unqueue_dispatch_commands() {
    let mut app = build_agent_app();
    let mut terminal = Terminal::new(TestBackend::new(110, 30)).unwrap();

    apply_engine_event(
        &mut app,
        TuiEngineEvent::ThreadStatusChanged {
            thread_id: "a1".to_string(),
            status: "streaming".to_string(),
        },
    );
    apply_engine_event(
        &mut app,
        TuiEngineEvent::TurnQueueUpdated {
            thread_id: "a1".to_string(),
            queued: vec![make_queued_item("q-1", "waiting prompt")],
            paused: false,
        },
    );
    app.pending_actions.clear();

    // Ctrl+C while busy cancels active turn (and pauses queue).
    assert!(app.handle_key_event(key(KeyCode::Char('c'), KeyModifiers::CONTROL)));
    assert!(app
        .pending_actions
        .iter()
        .any(|a| matches!(a, AppAction::CancelTurn { thread_id } if thread_id == "a1")));
    app.pending_actions.clear();

    // Reflect paused queue event and verify Queued Strip displays paused state.
    apply_engine_event(
        &mut app,
        TuiEngineEvent::TurnQueueUpdated {
            thread_id: "a1".to_string(),
            queued: vec![make_queued_item("q-1", "waiting prompt")],
            paused: true,
        },
    );
    draw_frame_mut(&mut terminal, &mut app).unwrap();
    let paused_screen = render_screen(&terminal);
    assert!(
        paused_screen.to_ascii_lowercase().contains("paused"),
        "Queued Strip must show paused indicator after Ctrl+C:\n{paused_screen}"
    );

    // /:resume-queue dispatches ResumeTurnQueue.
    type_str(&mut app, "/:resume-queue");
    assert!(app.handle_key_event(key(KeyCode::Enter, KeyModifiers::NONE)));
    assert!(
        app.pending_actions
            .iter()
            .any(|a| matches!(a, AppAction::ResumeTurnQueue { thread_id } if thread_id == "a1")),
        "/:resume-queue must emit ResumeTurnQueue: {:?}",
        app.pending_actions
    );
    app.pending_actions.clear();

    // /:unqueue dispatches PopQueuedPrompt.
    type_str(&mut app, "/:unqueue");
    assert!(app.handle_key_event(key(KeyCode::Enter, KeyModifiers::NONE)));
    assert!(
        app.pending_actions
            .iter()
            .any(|a| matches!(a, AppAction::PopQueuedPrompt { thread_id, queue_id } if thread_id == "a1" && queue_id == "q-1")),
        "/:unqueue must emit PopQueuedPrompt: {:?}",
        app.pending_actions
    );
}

#[test]
fn active_user_turn_pickup_indicator_and_transcript_sync_update_app_view() {
    let mut app = build_agent_app();
    let mut terminal = Terminal::new(TestBackend::new(110, 28)).unwrap();

    // Remote UserTurnStarted shows prompt immediately with active working indicator.
    apply_engine_event(
        &mut app,
        TuiEngineEvent::UserTurnStarted {
            thread_id: "a1".to_string(),
            queue_id: None,
            user_node_id: "u-remote".to_string(),
            content: "Prompt from another window".to_string(),
            attachment_count: 0,
        },
    );
    draw_frame_mut(&mut terminal, &mut app).unwrap();
    let active_screen = render_screen(&terminal);
    assert!(active_screen.contains("Prompt from another window"));
    assert!(
        active_screen.contains("working"),
        "expected active working pickup indicator on started turn:\n{active_screen}"
    );

    // TurnCompleted clears active working indicator.
    apply_engine_event(
        &mut app,
        TuiEngineEvent::StreamChunk {
            thread_id: "a1".to_string(),
            content: "Assistant reply".to_string(),
        },
    );
    apply_engine_event(
        &mut app,
        TuiEngineEvent::TurnCompleted {
            thread_id: "a1".to_string(),
            billed_tokens: None,
        },
    );
    draw_frame_mut(&mut terminal, &mut app).unwrap();
    let done_screen = render_screen(&terminal);
    assert!(
        !done_screen.contains("● working"),
        "active working indicator must clear after TurnCompleted:\n{done_screen}"
    );

    // ThreadTranscriptUpdated (/:resume broadcast) replaces thread transcript cleanly.
    apply_engine_event(
        &mut app,
        TuiEngineEvent::ThreadTranscriptUpdated {
            thread_id: "a1".to_string(),
            turns: vec![
                HydratedTurn {
                    id: "r-1".to_string(),
                    role: "user".to_string(),
                    content: "Resumed question".to_string(),
                },
                HydratedTurn {
                    id: "r-2".to_string(),
                    role: "assistant".to_string(),
                    content: "Resumed answer".to_string(),
                },
            ],
        },
    );
    draw_frame_mut(&mut terminal, &mut app).unwrap();
    let resumed_screen = render_screen(&terminal);
    assert!(resumed_screen.contains("Resumed question"));
    assert!(resumed_screen.contains("Resumed answer"));
}

#[tokio::test]
async fn runner_dispatches_tui_engine_port_queue_methods() {
    use grein_tui::runner::run_with_engine_events;
    use std::time::Duration;

    struct RecordingQueueEngine {
        calls: Mutex<Vec<String>>,
        event_tx: mpsc::UnboundedSender<TuiEngineEvent>,
        event_rx: Mutex<Option<mpsc::UnboundedReceiver<TuiEngineEvent>>>,
    }

    impl RecordingQueueEngine {
        fn new() -> Self {
            let (tx, rx) = mpsc::unbounded_channel();
            Self {
                calls: Mutex::new(Vec::new()),
                event_tx: tx,
                event_rx: Mutex::new(Some(rx)),
            }
        }
    }

    #[async_trait::async_trait]
    impl TuiEnginePort for RecordingQueueEngine {
        async fn hydrate_session(&self) -> io::Result<HydratedSession> {
            Ok(HydratedSession {
                active_thread_id: "a1".to_string(),
                threads: vec![HydratedThread {
                    id: "a1".to_string(),
                    title: "Agent One".to_string(),
                    active_user_node_id: Some("u-0".to_string()),
                    ..HydratedThread::default()
                }],
            })
        }
        async fn thread_metadata(&self) -> Result<Vec<ThreadMeta>, String> {
            Ok(vec![ThreadMeta {
                thread_id: "a1".to_string(),
                kind: ThreadKind::Agent,
                ..ThreadMeta::default()
            }])
        }
        async fn send_turn(&self, _thread_id: &str, _prompt: &str) -> io::Result<()> {
            Ok(())
        }
        async fn fork_thread(&self, _thread_id: &str, _anchor_id: &str) -> io::Result<String> {
            Ok("f1".to_string())
        }
        async fn merge_thread(&self, _source_id: &str, _target_id: &str) -> io::Result<()> {
            Ok(())
        }
        async fn resolve_permission(&self, _request_id: &str, _approved: bool) -> io::Result<()> {
            Ok(())
        }
        async fn subscribe_events(&self) -> io::Result<mpsc::UnboundedReceiver<TuiEngineEvent>> {
            self.event_rx
                .lock()
                .unwrap()
                .take()
                .ok_or_else(|| io::Error::other("already subscribed"))
        }
        async fn enqueue_thread_turn(
            &self,
            thread_id: &str,
            prompt: &str,
            _attachments: &[grein_core::ImageAttachment],
        ) -> io::Result<EnqueueTurnResult> {
            self.calls
                .lock()
                .unwrap()
                .push(format!("enqueue:{thread_id}:{prompt}"));
            Ok(EnqueueTurnResult {
                started: false,
                queue_id: "q-1".to_string(),
            })
        }
        async fn remove_queued_turn(
            &self,
            thread_id: &str,
            queue_id: &str,
        ) -> io::Result<RemovedQueuedTurn> {
            self.calls
                .lock()
                .unwrap()
                .push(format!("remove:{thread_id}:{queue_id}"));
            Ok(RemovedQueuedTurn {
                queue_id: queue_id.to_string(),
                content: "edited prompt".to_string(),
                attachments: Vec::new(),
            })
        }
        async fn resume_turn_queue(&self, thread_id: &str) -> io::Result<()> {
            self.calls
                .lock()
                .unwrap()
                .push(format!("resume:{thread_id}"));
            Ok(())
        }
        async fn steer_thread_turn(
            &self,
            thread_id: &str,
            prompt: &str,
            _attachments: &[grein_core::ImageAttachment],
        ) -> io::Result<EnqueueTurnResult> {
            self.calls
                .lock()
                .unwrap()
                .push(format!("steer:{thread_id}:{prompt}"));
            Ok(EnqueueTurnResult {
                started: true,
                queue_id: "q-steer".to_string(),
            })
        }
    }

    async fn wait_call(engine: &RecordingQueueEngine, expected: &str) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while !engine.calls.lock().unwrap().iter().any(|c| c == expected) {
            assert!(
                tokio::time::Instant::now() < deadline,
                "timed out waiting for call {expected:?}; got {:?}",
                *engine.calls.lock().unwrap()
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    let engine = Arc::new(RecordingQueueEngine::new());
    let (key_tx, key_rx) = mpsc::unbounded_channel();
    let mut terminal = Terminal::new(TestBackend::new(110, 30)).unwrap();
    let runner = tokio::spawn({
        let engine = Arc::clone(&engine) as Arc<dyn TuiEnginePort>;
        async move { run_with_engine_events(&mut terminal, App::new(), engine, key_rx).await }
    });

    // 1. EnqueuePrompt via Enter while busy
    for ch in "queued item".chars() {
        key_tx
            .send(Event::Key(key(KeyCode::Char(ch), KeyModifiers::NONE)))
            .unwrap();
    }
    key_tx
        .send(Event::Key(key(KeyCode::Enter, KeyModifiers::NONE)))
        .unwrap();
    wait_call(&engine, "enqueue:a1:queued item").await;

    // 2. PopQueuedPrompt via /:unqueue (also resolves local-pending-* -> q-1)
    for ch in "/:unqueue".chars() {
        key_tx
            .send(Event::Key(key(KeyCode::Char(ch), KeyModifiers::NONE)))
            .unwrap();
    }
    key_tx
        .send(Event::Key(key(KeyCode::Enter, KeyModifiers::NONE)))
        .unwrap();
    wait_call(&engine, "remove:a1:q-1").await;
    // Allow QueuedPromptPopped local event to populate composer before Ctrl+Enter
    tokio::time::sleep(Duration::from_millis(20)).await;

    // 3. SteerPrompt via Ctrl+Enter
    key_tx
        .send(Event::Key(key(KeyCode::Enter, KeyModifiers::CONTROL)))
        .unwrap();
    wait_call(&engine, "steer:a1:edited prompt").await;

    // 4. ResumeTurnQueue via /:resume-queue when paused
    let _ = engine.event_tx.send(TuiEngineEvent::TurnQueueUpdated {
        thread_id: "a1".to_string(),
        queued: vec![make_queued_item("q-2", "waiting prompt")],
        paused: true,
    });
    tokio::time::sleep(Duration::from_millis(20)).await;
    for ch in "/:resume-queue".chars() {
        key_tx
            .send(Event::Key(key(KeyCode::Char(ch), KeyModifiers::NONE)))
            .unwrap();
    }
    key_tx
        .send(Event::Key(key(KeyCode::Enter, KeyModifiers::NONE)))
        .unwrap();
    wait_call(&engine, "resume:a1").await;

    // Quit cleanly (thread a1 is busy, so confirm with 'y')
    for ch in "/:quit".chars() {
        key_tx
            .send(Event::Key(key(KeyCode::Char(ch), KeyModifiers::NONE)))
            .unwrap();
    }
    key_tx
        .send(Event::Key(key(KeyCode::Enter, KeyModifiers::NONE)))
        .unwrap();
    tokio::time::sleep(Duration::from_millis(20)).await;
    key_tx
        .send(Event::Key(key(KeyCode::Char('y'), KeyModifiers::NONE)))
        .unwrap();

    runner.await.unwrap().unwrap();

    let recorded = engine.calls.lock().unwrap().clone();
    assert_eq!(
        recorded,
        vec![
            "enqueue:a1:queued item",
            "remove:a1:q-1",
            "steer:a1:edited prompt",
            "resume:a1",
        ]
    );
}
