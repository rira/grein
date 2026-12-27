use std::io;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crossterm::event::{
    Event, KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use grein_core::ImageAttachment;
use grein_tui::app::{App, AppAction, FocusedPane, PendingPermission};
use grein_tui::engine_port::{
    EnqueueTurnResult, HydratedSession, HydratedThread, HydratedTurn, QueuedTurnSummary,
    RemovedQueuedTurn, TuiEngineEvent, TuiEnginePort,
};
use grein_tui::render::render_app_mut;
use grein_tui::runner::{apply_engine_event, apply_hydrated_session, run_with_engine_events};
use grein_tui::transcript::{TranscriptBlock, UserTurnStatus};
use ratatui::backend::TestBackend;
use ratatui::Terminal;
use tokio::sync::mpsc;

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn ctrl(ch: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(ch), KeyModifiers::CONTROL)
}

fn ctrl_enter() -> KeyEvent {
    KeyEvent::new(KeyCode::Enter, KeyModifiers::CONTROL)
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

fn setup_hydrated_app(thread_id: &str, turns: Vec<HydratedTurn>) -> App {
    let mut app = App::new();
    apply_hydrated_session(
        &mut app,
        &HydratedSession {
            active_thread_id: thread_id.to_string(),
            threads: vec![HydratedThread {
                id: thread_id.to_string(),
                title: "Main".to_string(),
                turns,
                ..HydratedThread::default()
            }],
        },
    );
    app.set_focus(FocusedPane::Composer);
    app
}

#[derive(Default)]
struct QueueCalls {
    enqueued: Vec<(String, String, Vec<ImageAttachment>)>,
    steered: Vec<(String, String, Vec<ImageAttachment>)>,
    removed: Vec<(String, String)>,
    resumed: Vec<String>,
    cancelled: Vec<String>,
}

struct MockQueueEngine {
    session: HydratedSession,
    calls: Arc<Mutex<QueueCalls>>,
    event_tx: mpsc::UnboundedSender<TuiEngineEvent>,
    event_rx: Mutex<Option<mpsc::UnboundedReceiver<TuiEngineEvent>>>,
    next_queue_seq: Mutex<usize>,
    removed_payload: Mutex<Option<RemovedQueuedTurn>>,
    busy_on_enqueue: Mutex<bool>,
}

impl MockQueueEngine {
    fn new(session: HydratedSession) -> Self {
        let (tx, rx) = mpsc::unbounded_channel();
        Self {
            session,
            calls: Arc::new(Mutex::new(QueueCalls::default())),
            event_tx: tx,
            event_rx: Mutex::new(Some(rx)),
            next_queue_seq: Mutex::new(0),
            removed_payload: Mutex::new(None),
            busy_on_enqueue: Mutex::new(false),
        }
    }

    fn set_busy_on_enqueue(&self, busy: bool) {
        *self.busy_on_enqueue.lock().unwrap() = busy;
    }

    fn set_removed_payload(&self, payload: RemovedQueuedTurn) {
        *self.removed_payload.lock().unwrap() = Some(payload);
    }

    fn emit(&self, ev: TuiEngineEvent) {
        let _ = self.event_tx.send(ev);
    }
}

#[async_trait::async_trait]
impl TuiEnginePort for MockQueueEngine {
    async fn hydrate_session(&self) -> io::Result<HydratedSession> {
        Ok(self.session.clone())
    }

    async fn send_turn(&self, _thread_id: &str, _prompt: &str) -> io::Result<()> {
        Ok(())
    }

    async fn fork_thread(&self, _thread_id: &str, _anchor_id: &str) -> io::Result<String> {
        Ok("fork-1".to_string())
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

    async fn cancel_turn(&self, thread_id: &str) -> io::Result<()> {
        self.calls
            .lock()
            .unwrap()
            .cancelled
            .push(thread_id.to_string());
        Ok(())
    }

    async fn enqueue_thread_turn(
        &self,
        thread_id: &str,
        prompt: &str,
        attachments: &[ImageAttachment],
    ) -> io::Result<EnqueueTurnResult> {
        self.calls.lock().unwrap().enqueued.push((
            thread_id.to_string(),
            prompt.to_string(),
            attachments.to_vec(),
        ));
        let mut seq = self.next_queue_seq.lock().unwrap();
        *seq += 1;
        let qid = format!("q-{}", *seq);
        let started = !*self.busy_on_enqueue.lock().unwrap();
        if started {
            let _ = self.event_tx.send(TuiEngineEvent::UserTurnStarted {
                thread_id: thread_id.to_string(),
                queue_id: Some(qid.clone()),
                user_node_id: format!("node-{}", *seq),
                content: prompt.to_string(),
                attachment_count: attachments.len(),
            });
        }
        Ok(EnqueueTurnResult {
            queue_id: qid,
            started,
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
            .removed
            .push((thread_id.to_string(), queue_id.to_string()));
        if let Some(payload) = self.removed_payload.lock().unwrap().take() {
            Ok(payload)
        } else {
            Ok(RemovedQueuedTurn {
                queue_id: queue_id.to_string(),
                content: "recalled prompt".to_string(),
                attachments: Vec::new(),
            })
        }
    }

    async fn resume_turn_queue(&self, thread_id: &str) -> io::Result<()> {
        self.calls
            .lock()
            .unwrap()
            .resumed
            .push(thread_id.to_string());
        Ok(())
    }

    async fn steer_thread_turn(
        &self,
        thread_id: &str,
        prompt: &str,
        attachments: &[ImageAttachment],
    ) -> io::Result<EnqueueTurnResult> {
        self.calls.lock().unwrap().steered.push((
            thread_id.to_string(),
            prompt.to_string(),
            attachments.to_vec(),
        ));
        Ok(EnqueueTurnResult {
            queue_id: "steer-1".to_string(),
            started: true,
        })
    }
}

#[test]
fn busy_enter_queues_without_clobbering_active_turn_or_transcript() {
    let mut app = setup_hydrated_app("t-1", Vec::new());
    app.submit_composer_prompt("first prompt");
    assert_eq!(
        app.thread_store
            .thread_statuses
            .get("t-1")
            .map(String::as_str),
        Some("streaming")
    );
    app.pending_actions.clear();

    // Simulate active tool and metrics on Turn 1
    apply_engine_event(
        &mut app,
        TuiEngineEvent::ToolInvoked {
            thread_id: "t-1".to_string(),
            tool_name: "bash".to_string(),
            tool_call_id: Some("tc-1".to_string()),
            summary: Some("cargo test".to_string()),
            started_at_ms: Some(10_000),
        },
    );
    app.thread_store
        .thread_turn_started_ms
        .insert("t-1".to_string(), 9_000);

    // Submit Turn 2 while busy
    app.composer.input_buffer = "queued second prompt".to_string();
    app.composer.cursor_position = app.composer.input_buffer.len();
    app.handle_key_event(key(KeyCode::Enter));

    // Must emit EnqueuePrompt, NOT SendPrompt
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::EnqueuePrompt {
            thread_id: "t-1".to_string(),
            prompt: "queued second prompt".to_string(),
            attachments: Vec::new(),
        })
    );

    // Transcript must NOT have a UserTurn for "queued second prompt"
    assert!(!app
        .thread_store
        .active_transcript_md
        .contains("queued second prompt"));
    let blocks = &app.thread_store.thread_blocks.get("t-1").unwrap().blocks;
    assert_eq!(
        blocks
            .iter()
            .filter(|b| matches!(b, TranscriptBlock::UserTurn { .. }))
            .count(),
        1
    );

    // Active tool & turn started ms must NOT be clobbered
    assert_eq!(
        app.thread_store
            .thread_active_tool
            .get("t-1")
            .and_then(|o| o.as_deref()),
        Some("bash")
    );
    assert_eq!(
        app.thread_store
            .thread_active_tools
            .get("t-1")
            .map(Vec::len),
        Some(1)
    );
    assert_eq!(
        app.thread_store.thread_turn_started_ms.get("t-1"),
        Some(&9_000)
    );

    // Optimistically mirrored in thread_queued_turns
    let queued = app.thread_store.thread_queued_turns.get("t-1").unwrap();
    assert_eq!(queued.len(), 1);
    assert_eq!(queued[0].content, "queued second prompt");
}

#[test]
fn ctrl_enter_when_busy_steers_or_resumes_paused_queue_and_idle_inserts_newline() {
    let mut app = setup_hydrated_app("t-1", Vec::new());

    app.composer.input_buffer = "line1".to_string();
    app.composer.cursor_position = 5;
    app.handle_key_event(ctrl_enter());
    assert_eq!(app.composer.input_buffer, "line1\n");
    assert!(app.pending_actions.is_empty());

    // Make thread busy
    app.thread_store
        .thread_statuses
        .insert("t-1".to_string(), "streaming".to_string());
    app.composer.input_buffer = "steer now".to_string();
    app.composer.cursor_position = 9;
    app.handle_key_event(ctrl_enter());

    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::SteerPrompt {
            thread_id: "t-1".to_string(),
            prompt: "steer now".to_string(),
            attachments: Vec::new(),
        })
    );
    assert!(app.composer.input_buffer.is_empty());

    app.thread_store
        .thread_queue_paused
        .insert("t-1".to_string());
    app.handle_key_event(ctrl_enter());
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::ResumeTurnQueue {
            thread_id: "t-1".to_string(),
        })
    );
}

#[test]
fn queued_strip_renders_paused_and_unpaused_states_and_mouse_click_hits() {
    let mut app = setup_hydrated_app("t-1", Vec::new());
    app.thread_store
        .thread_statuses
        .insert("t-1".to_string(), "streaming".to_string());
    apply_engine_event(
        &mut app,
        TuiEngineEvent::TurnQueueUpdated {
            thread_id: "t-1".to_string(),
            queued: vec![
                QueuedTurnSummary {
                    queue_id: "q-1".to_string(),
                    content: "check tests after build".to_string(),
                    attachment_count: 1,
                    created_at_ms: 100,
                },
                QueuedTurnSummary {
                    queue_id: "q-2".to_string(),
                    content: "update changelog".to_string(),
                    attachment_count: 0,
                    created_at_ms: 200,
                },
            ],
            paused: false,
        },
    );

    let mut terminal = Terminal::new(TestBackend::new(100, 30)).unwrap();
    terminal.draw(|f| render_app_mut(f, &mut app)).unwrap();
    let screen = render_screen(&terminal);

    assert!(screen.contains("Queued (2)"), "screen:\n{screen}");
    assert!(
        screen.contains("check tests after build"),
        "screen:\n{screen}"
    );
    assert!(screen.contains("update changelog"), "screen:\n{screen}");
    assert!(
        screen.contains("Enter queue") && screen.contains("Ctrl+Enter steer"),
        "expected busy composer border hint:\n{screen}"
    );

    // Pause queue and re-render
    apply_engine_event(
        &mut app,
        TuiEngineEvent::TurnQueueUpdated {
            thread_id: "t-1".to_string(),
            queued: vec![QueuedTurnSummary {
                queue_id: "q-1".to_string(),
                content: "check tests after build".to_string(),
                attachment_count: 0,
                created_at_ms: 100,
            }],
            paused: true,
        },
    );
    terminal.draw(|f| render_app_mut(f, &mut app)).unwrap();
    let paused_screen = render_screen(&terminal);
    assert!(paused_screen.contains("paused"), "screen:\n{paused_screen}");
    assert!(paused_screen.contains("Resume"), "screen:\n{paused_screen}");

    let hit_map = app
        .interaction
        .queued_strip_hit_map
        .clone()
        .expect("queued_strip_hit_map must be populated");
    assert_eq!(hit_map.items.len(), 1);
    let resume_rect = hit_map
        .resume_rect
        .expect("resume_rect must exist when paused");

    // Clicking queued item enters in-place edit mode without popping
    app.pending_actions.clear();
    let item_rect = hit_map.items[0].rect;
    assert!(app.handle_mouse_event(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: item_rect.x,
        row: item_rect.y,
        modifiers: KeyModifiers::NONE,
    }));
    assert_eq!(
        app.composer
            .editing_queued
            .as_ref()
            .map(|e| (e.thread_id.as_str(), e.queue_id.as_str())),
        Some(("t-1", "q-1"))
    );
    assert!(app.pending_actions.is_empty());
    assert!(app.handle_key_event(key(KeyCode::Esc)));
    assert!(app.composer.editing_queued.is_none());

    // Clicking Resume pill dispatches ResumeTurnQueue
    assert!(app.handle_mouse_event(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: resume_rect.x,
        row: resume_rect.y,
        modifiers: KeyModifiers::NONE,
    }));
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::ResumeTurnQueue {
            thread_id: "t-1".to_string(),
        })
    );
}

#[test]
fn up_recalls_latest_queued_prompt_before_history_and_ctrl_c_pauses_queue() {
    let mut app = setup_hydrated_app("t-1", Vec::new());
    app.composer.composer_history.record("old history item");
    app.thread_store
        .thread_statuses
        .insert("t-1".to_string(), "streaming".to_string());
    apply_engine_event(
        &mut app,
        TuiEngineEvent::TurnQueueUpdated {
            thread_id: "t-1".to_string(),
            queued: vec![
                QueuedTurnSummary {
                    queue_id: "q-1".to_string(),
                    content: "first queued".to_string(),
                    attachment_count: 0,
                    created_at_ms: 10,
                },
                QueuedTurnSummary {
                    queue_id: "q-2".to_string(),
                    content: "latest queued".to_string(),
                    attachment_count: 0,
                    created_at_ms: 20,
                },
            ],
            paused: false,
        },
    );

    // Up with empty composer enters in-place edit mode for latest queued item ("q-2"), not history
    assert!(app.handle_key_event(key(KeyCode::Up)));
    assert_eq!(
        app.composer
            .editing_queued
            .as_ref()
            .map(|e| (e.thread_id.as_str(), e.queue_id.as_str())),
        Some(("t-1", "q-2"))
    );
    assert_eq!(app.composer.input_buffer, "latest queued");
    assert!(app.pending_actions.is_empty());
    assert!(app.handle_key_event(key(KeyCode::Esc)));
    assert!(app.composer.editing_queued.is_none());
    assert!(app.composer.input_buffer.is_empty());

    // Ctrl+C while busy with queued items marks queue paused locally
    assert!(app.handle_key_event(ctrl('c')));
    assert!(app.thread_store.thread_queue_paused.contains("t-1"));
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::CancelTurn {
            thread_id: "t-1".to_string(),
        })
    );

    // /:resume-queue and /:unqueue commands
    app.pending_actions.clear();
    app.submit_composer_prompt("/:resume-queue");
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::ResumeTurnQueue {
            thread_id: "t-1".to_string(),
        })
    );

    app.submit_composer_prompt("/:unqueue");
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::PopQueuedPrompt {
            thread_id: "t-1".to_string(),
            queue_id: "q-2".to_string(),
        })
    );
}

#[test]
fn user_turn_pickup_indicator_and_deferred_permission_promotion() {
    let mut app = setup_hydrated_app(
        "t-1",
        vec![HydratedTurn {
            id: "u-1".to_string(),
            role: "user".to_string(),
            content: "active user prompt".to_string(),
        }],
    );
    // HydratedThread with active_user_node_id marks that turn Active
    apply_hydrated_session(
        &mut app,
        &HydratedSession {
            active_thread_id: "t-1".to_string(),
            threads: vec![HydratedThread {
                id: "t-1".to_string(),
                title: "Main".to_string(),
                turns: vec![HydratedTurn {
                    id: "u-1".to_string(),
                    role: "user".to_string(),
                    content: "active user prompt".to_string(),
                }],
                active_user_node_id: Some("u-1".to_string()),
                ..HydratedThread::default()
            }],
        },
    );
    app.set_focus(FocusedPane::Composer);
    let blocks = &app.thread_store.thread_blocks.get("t-1").unwrap().blocks;
    assert!(matches!(
        &blocks[0],
        TranscriptBlock::UserTurn {
            node_id: Some(id),
            status: UserTurnStatus::Active,
            ..
        } if id == "u-1"
    ));

    let mut terminal = Terminal::new(TestBackend::new(100, 24)).unwrap();
    terminal.draw(|f| render_app_mut(f, &mut app)).unwrap();
    let active_screen = render_screen(&terminal);
    assert!(
        active_screen.contains("working"),
        "expected working pill:\n{active_screen}"
    );

    // TurnCompleted transitions UserTurnStatus::Active -> Completed and invalidates render
    apply_engine_event(
        &mut app,
        TuiEngineEvent::TurnCompleted {
            thread_id: "t-1".to_string(),
            billed_tokens: None,
        },
    );
    let blocks_after = &app.thread_store.thread_blocks.get("t-1").unwrap().blocks;
    assert!(matches!(
        &blocks_after[0],
        TranscriptBlock::UserTurn {
            status: UserTurnStatus::Completed,
            ..
        }
    ));
    terminal.draw(|f| render_app_mut(f, &mut app)).unwrap();
    let done_screen = render_screen(&terminal);
    assert!(
        !done_screen.contains("working"),
        "working pill should clear:\n{done_screen}"
    );

    // Deferred permission promotion when draft is cleared (Backspace-to-empty, Ctrl+U, Ctrl+C, submit)
    app.composer.input_buffer = "x".to_string();
    app.composer.cursor_position = 1;
    let mut perm = PendingPermission::simple("p-1", "Allow bash?");
    perm.thread_id = Some("t-1".to_string());
    app.push_permission(perm);
    assert!(
        app.active_permission().is_none(),
        "must defer while typing draft"
    );

    // Backspace to empty must promote immediately!
    app.handle_key_event(key(KeyCode::Backspace));
    assert_eq!(
        app.active_permission().map(|p| p.request_id.as_str()),
        Some("p-1")
    );
}

#[derive(Clone)]
struct SharedTestBackend(Arc<Mutex<TestBackend>>);

impl SharedTestBackend {
    fn new(width: u16, height: u16) -> Self {
        Self(Arc::new(Mutex::new(TestBackend::new(width, height))))
    }

    fn screen_text(&self) -> String {
        let guard = self.0.lock().unwrap();
        let buf = guard.buffer();
        let mut out = String::new();
        for y in 0..buf.area.height {
            for x in 0..buf.area.width {
                out.push_str(buf[(x, y)].symbol());
            }
            out.push('\n');
        }
        out
    }
}

impl ratatui::backend::Backend for SharedTestBackend {
    fn draw<'a, I>(&mut self, content: I) -> io::Result<()>
    where
        I: Iterator<Item = (u16, u16, &'a ratatui::buffer::Cell)>,
    {
        self.0.lock().unwrap().draw(content)
    }

    fn hide_cursor(&mut self) -> io::Result<()> {
        self.0.lock().unwrap().hide_cursor()
    }

    fn show_cursor(&mut self) -> io::Result<()> {
        self.0.lock().unwrap().show_cursor()
    }

    fn get_cursor_position(&mut self) -> io::Result<ratatui::layout::Position> {
        self.0.lock().unwrap().get_cursor_position()
    }

    fn set_cursor_position<P: Into<ratatui::layout::Position>>(
        &mut self,
        position: P,
    ) -> io::Result<()> {
        self.0.lock().unwrap().set_cursor_position(position)
    }

    fn clear(&mut self) -> io::Result<()> {
        self.0.lock().unwrap().clear()
    }

    fn clear_region(&mut self, clear_type: ratatui::backend::ClearType) -> io::Result<()> {
        self.0.lock().unwrap().clear_region(clear_type)
    }

    fn size(&self) -> io::Result<ratatui::layout::Size> {
        self.0.lock().unwrap().size()
    }

    fn window_size(&mut self) -> io::Result<ratatui::backend::WindowSize> {
        self.0.lock().unwrap().window_size()
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.lock().unwrap().flush()
    }
}

async fn wait_until<F: FnMut() -> bool>(mut cond: F, label: &str) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while !cond() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for condition: {label}"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

#[tokio::test]
async fn runner_multi_instance_sync_dedupes_local_and_appends_remote_and_pops_to_composer() {
    let session = HydratedSession {
        active_thread_id: "t-1".to_string(),
        threads: vec![HydratedThread {
            id: "t-1".to_string(),
            title: "Main".to_string(),
            turns: Vec::new(),
            ..HydratedThread::default()
        }],
    };
    let engine = Arc::new(MockQueueEngine::new(session));
    let calls = Arc::clone(&engine.calls);

    let (key_tx, key_rx) = mpsc::unbounded_channel();
    let shared_backend = SharedTestBackend::new(100, 30);
    let mut terminal = Terminal::new(shared_backend.clone()).unwrap();
    let app = App::new();

    let runner = tokio::spawn({
        let engine = Arc::clone(&engine) as Arc<dyn TuiEnginePort>;
        async move { run_with_engine_events(&mut terminal, app, engine, key_rx).await }
    });

    // 1. Local submit -> MockQueueEngine emits UserTurnStarted with same prompt
    for ch in "local hi".chars() {
        key_tx.send(Event::Key(key(KeyCode::Char(ch)))).unwrap();
    }
    key_tx.send(Event::Key(key(KeyCode::Enter))).unwrap();
    wait_until(
        || {
            !calls.lock().unwrap().enqueued.is_empty()
                && shared_backend.screen_text().contains("local hi")
        },
        "local hi enqueued and rendered",
    )
    .await;

    // 2. Remote instance (Screen 2) starts a turn -> UserTurnStarted with different prompt
    engine.emit(TuiEngineEvent::UserTurnStarted {
        thread_id: "t-1".to_string(),
        queue_id: Some("remote-q1".to_string()),
        user_node_id: "remote-u1".to_string(),
        content: "from screen 2".to_string(),
        attachment_count: 0,
    });
    wait_until(
        || shared_backend.screen_text().contains("from screen 2"),
        "remote turn rendered",
    )
    .await;

    let mid_screen = shared_backend.screen_text();
    assert_eq!(
        mid_screen.matches("local hi").count(),
        1,
        "local turn must appear exactly once after dedupe:\n{mid_screen}"
    );
    assert!(
        mid_screen.contains("from screen 2"),
        "remote turn must be appended:\n{mid_screen}"
    );

    // 3. TurnQueueUpdated puts q-99 in queue, then Up pops it via remove_queued_turn -> composer
    let att = ImageAttachment {
        mime_type: "image/png".to_string(),
        data_base64: "AAAA".to_string(),
        label: None,
    };
    engine.set_removed_payload(RemovedQueuedTurn {
        queue_id: "q-99".to_string(),
        content: "edited queued prompt".to_string(),
        attachments: vec![att.clone()],
    });
    engine.emit(TuiEngineEvent::TurnQueueUpdated {
        thread_id: "t-1".to_string(),
        queued: vec![QueuedTurnSummary {
            queue_id: "q-99".to_string(),
            content: "edited queued prompt".to_string(),
            attachment_count: 1,
            created_at_ms: 500,
        }],
        paused: false,
    });
    wait_until(
        || shared_backend.screen_text().contains("Queued (1)"),
        "queued strip rendered",
    )
    .await;

    // /:unqueue pops q-99 into composer, then Enter submits the recalled prompt + attachment
    engine.set_busy_on_enqueue(true);
    for ch in "/:unqueue".chars() {
        key_tx.send(Event::Key(key(KeyCode::Char(ch)))).unwrap();
    }
    key_tx.send(Event::Key(key(KeyCode::Enter))).unwrap();
    wait_until(
        || {
            !calls.lock().unwrap().removed.is_empty()
                && !shared_backend.screen_text().contains("Queued (1)")
                && shared_backend
                    .screen_text()
                    .contains("edited queued prompt")
        },
        "queued prompt popped into composer",
    )
    .await;

    key_tx.send(Event::Key(key(KeyCode::Enter))).unwrap();
    wait_until(
        || calls.lock().unwrap().enqueued.len() >= 2,
        "recalled prompt re-submitted",
    )
    .await;

    let final_screen = shared_backend.screen_text();
    assert_eq!(
        final_screen.matches("local hi").count(),
        1,
        "local turn must remain deduped in rendered screen:\n{final_screen}"
    );
    assert!(
        final_screen.contains("from screen 2"),
        "remote turn must remain in rendered screen:\n{final_screen}"
    );

    // Quit cleanly
    for ch in "/:quit".chars() {
        key_tx.send(Event::Key(key(KeyCode::Char(ch)))).unwrap();
    }
    key_tx.send(Event::Key(key(KeyCode::Enter))).unwrap();
    wait_until(
        || shared_backend.screen_text().contains("Quit"),
        "quit confirmation modal shown",
    )
    .await;
    key_tx.send(Event::Key(key(KeyCode::Char('y')))).unwrap();

    runner.await.unwrap().unwrap();

    let guard = calls.lock().unwrap();
    assert_eq!(guard.removed, vec![("t-1".to_string(), "q-99".to_string())]);
    assert_eq!(guard.enqueued.len(), 2);
    assert_eq!(guard.enqueued[0].1, "local hi");
    assert_eq!(guard.enqueued[1].1, "edited queued prompt");
    assert_eq!(guard.enqueued[1].2, vec![att]);
}
