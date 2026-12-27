use std::io;
use std::sync::{Arc, Mutex};

use crossterm::event::{
    Event, KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use grein_core::{
    decode_spans_ndjson, ExecutionSpan, SpanKind, SpanPhase, EXECUTION_SPAN_SCHEMA_VERSION,
};
use grein_tui::app::{App, AppAction, FocusedPane};
use grein_tui::clipboard::ClipboardPort;
use grein_tui::engine_port::{
    HydratedSession, HydratedThread, ThreadMeta, TuiEngineEvent, TuiEnginePort,
};
use grein_tui::keymap::BindableAction;
use grein_tui::render::render_mut;
use grein_tui::runner::{
    apply_engine_event, apply_hydrated_session, draw_frame_mut, run_with_engine_events_and_services,
};
use grein_tui::terminal::{Osc8Backend, RawOscWriter, ScreenLinkOverlay};
use grein_tui::TuiServices;
use ratatui::backend::{Backend, ClearType, TestBackend, WindowSize};
use ratatui::buffer::Cell;
use ratatui::layout::{Position, Size};
use ratatui::Terminal;
use tokio::sync::mpsc;

struct SpyOscBackend {
    inner: TestBackend,
    stream: Vec<u8>,
}

impl SpyOscBackend {
    fn new(width: u16, height: u16) -> Self {
        Self {
            inner: TestBackend::new(width, height),
            stream: Vec::new(),
        }
    }

    fn stream_str(&self) -> String {
        String::from_utf8_lossy(&self.stream).to_string()
    }
}

impl RawOscWriter for SpyOscBackend {
    fn write_osc_bytes(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.stream.extend_from_slice(bytes);
        Ok(())
    }
}

impl Backend for SpyOscBackend {
    fn draw<'a, I>(&mut self, content: I) -> io::Result<()>
    where
        I: Iterator<Item = (u16, u16, &'a Cell)>,
    {
        self.inner.draw(content)
    }

    fn hide_cursor(&mut self) -> io::Result<()> {
        self.inner.hide_cursor()
    }

    fn show_cursor(&mut self) -> io::Result<()> {
        self.inner.show_cursor()
    }

    fn get_cursor_position(&mut self) -> io::Result<Position> {
        self.inner.get_cursor_position()
    }

    fn set_cursor_position<P: Into<Position>>(&mut self, position: P) -> io::Result<()> {
        self.inner.set_cursor_position(position)
    }

    fn clear(&mut self) -> io::Result<()> {
        self.inner.clear()
    }

    fn clear_region(&mut self, clear_type: ClearType) -> io::Result<()> {
        self.inner.clear_region(clear_type)
    }

    fn size(&self) -> io::Result<Size> {
        self.inner.size()
    }

    fn window_size(&mut self) -> io::Result<WindowSize> {
        self.inner.window_size()
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

#[derive(Default)]
struct RecordingClipboard {
    copied: Mutex<Vec<String>>,
}

impl ClipboardPort for RecordingClipboard {
    fn read_primary(&self) -> Result<String, String> {
        Ok(String::new())
    }

    fn read_clipboard(&self) -> Result<String, String> {
        Ok(self
            .copied
            .lock()
            .unwrap()
            .last()
            .cloned()
            .unwrap_or_default())
    }

    fn copy(&self, text: &str) -> Result<String, String> {
        self.copied.lock().unwrap().push(text.to_string());
        Ok("recording".to_string())
    }
}

struct TraceEngine {
    spans: Mutex<Vec<ExecutionSpan>>,
}

#[async_trait::async_trait]
impl TuiEnginePort for TraceEngine {
    async fn hydrate_session(&self) -> io::Result<HydratedSession> {
        Ok(HydratedSession {
            active_thread_id: "t1".to_string(),
            threads: vec![HydratedThread {
                id: "t1".to_string(),
                title: "Trace Target".to_string(),
                custom_name: None,
                agent_provider: Some("claude".to_string()),
                ..HydratedThread::default()
            }],
        })
    }

    async fn send_turn(&self, _thread_id: &str, _prompt: &str) -> io::Result<()> {
        Ok(())
    }

    async fn fork_thread(&self, _thread_id: &str, _anchor_id: &str) -> io::Result<String> {
        Ok("t2".to_string())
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

    async fn list_execution_spans(&self, thread_id: &str) -> io::Result<Vec<ExecutionSpan>> {
        Ok(self
            .spans
            .lock()
            .unwrap()
            .iter()
            .filter(|s| s.thread_id == thread_id)
            .cloned()
            .collect())
    }
}

#[allow(clippy::too_many_arguments)]
fn span(
    span_id: &str,
    trace_id: &str,
    parent_span_id: Option<&str>,
    kind: SpanKind,
    name: &str,
    phase: SpanPhase,
    started_at_ms: u64,
    ended_at_ms: Option<u64>,
) -> ExecutionSpan {
    ExecutionSpan {
        schema_version: EXECUTION_SPAN_SCHEMA_VERSION.to_string(),
        trace_id: trace_id.to_string(),
        span_id: span_id.to_string(),
        parent_span_id: parent_span_id.map(str::to_string),
        thread_id: "t1".to_string(),
        kind,
        name: name.to_string(),
        phase,
        started_at_ms,
        ended_at_ms,
        input_tokens: None,
        output_tokens: None,
        summary: None,
        detail: None,
        file_paths: Vec::new(),
        exit_code: None,
        error: None,
    }
}

fn render_text(terminal: &Terminal<TestBackend>) -> String {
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
    for (y, line) in screen.lines().enumerate() {
        if let Some(byte_idx) = line.find(needle) {
            let col = line[..byte_idx].chars().count() as u16;
            return Some((col, y as u16));
        }
    }
    None
}

fn sample_two_turn_spans() -> Vec<ExecutionSpan> {
    let mut t1 = span(
        "turn:1",
        "tr-1",
        None,
        SpanKind::Turn,
        "Turn 1",
        SpanPhase::Completed,
        1_000,
        Some(2_000),
    );
    t1.input_tokens = Some(1_200);
    t1.output_tokens = Some(300);

    let mut old_tool = span(
        "tool:old",
        "tr-1",
        Some("turn:1"),
        SpanKind::Tool,
        "Read",
        SpanPhase::Completed,
        1_100,
        Some(1_500),
    );
    old_tool.summary = Some("Read Cargo.toml".to_string());

    let mut t2 = span(
        "turn:2",
        "tr-2",
        None,
        SpanKind::Turn,
        "Turn 2",
        SpanPhase::Completed,
        10_000,
        Some(14_200),
    );
    t2.input_tokens = Some(18_400);
    t2.output_tokens = Some(2_100);

    let sub = span(
        "subagent:sa-1",
        "tr-2",
        Some("turn:2"),
        SpanKind::Subagent,
        "Backend Reviewer",
        SpanPhase::Completed,
        10_200,
        Some(12_800),
    );
    let mut c1 = span(
        "sa-tool-1",
        "tr-2",
        Some("subagent:sa-1"),
        SpanKind::Tool,
        "Read",
        SpanPhase::Completed,
        10_300,
        Some(11_000),
    );
    c1.detail = Some(
        (1..=15)
            .map(|i| format!("detail line {i}"))
            .collect::<Vec<_>>()
            .join("\n"),
    );
    c1.file_paths = vec!["/repo/src/lib.rs".to_string()];

    let mut wait = span(
        "perm:1",
        "tr-2",
        Some("turn:2"),
        SpanKind::WaitPermission,
        "Bash",
        SpanPhase::Completed,
        12_900,
        Some(13_900),
    );
    wait.summary = Some("Allow cargo test".to_string());
    wait.detail = Some(
        (1..=16)
            .map(|i| format!("full detail line {i}"))
            .collect::<Vec<_>>()
            .join("\n"),
    );
    wait.file_paths = vec!["/repo/Cargo.toml".to_string()];
    wait.exit_code = Some(0);

    vec![t1, old_tool, t2, sub, c1, wait]
}

fn seed_four_threads_app() -> App {
    let mut app = App::new();
    apply_hydrated_session(
        &mut app,
        &HydratedSession {
            active_thread_id: "t1".to_string(),
            threads: ["t1", "t2", "t3", "t4"]
                .into_iter()
                .map(|id| HydratedThread {
                    id: id.to_string(),
                    title: format!("Agent {id}"),
                    agent_provider: Some("claude".to_string()),
                    ..HydratedThread::default()
                })
                .collect(),
        },
    );
    apply_engine_event(
        &mut app,
        TuiEngineEvent::ThreadMetadataUpdated {
            meta: ["t1", "t2", "t3", "t4"]
                .into_iter()
                .map(|id| ThreadMeta {
                    thread_id: id.to_string(),
                    cwd: Some("/repo".to_string()),
                    agent_provider: Some("claude".to_string()),
                    ..ThreadMeta::default()
                })
                .collect(),
        },
    );
    app
}

#[test]
fn trace_inspector_opens_via_slash_manage_key_and_write_chord_with_four_grid_stage_mount() {
    let mut app = seed_four_threads_app();
    app.execute_sidebar_command(":pin t2 1");
    app.execute_sidebar_command(":pin t3 2");
    app.execute_sidebar_command(":pin t4 3");
    app.switch_thread("t1");

    // In 3-pin 2x2 grid, opening /:trace mounts Stage cleanly for INSPECT · TRACE.
    assert!(app.execute_slash_command("/trace", false));
    assert!(app.is_trace_inspector_visible());

    let mut term = Terminal::new(TestBackend::new(120, 32)).unwrap();
    draw_frame_mut(&mut term, &mut app).unwrap();
    let screen = render_text(&term);
    assert!(screen.contains("INSPECT · TRACE"), "{screen}");
    assert!(screen.contains("Stage · ◈ Trace"), "{screen}");
    assert!(screen.contains("Agent t2"), "{screen}");
    assert!(screen.contains("Agent t3"), "{screen}");
    assert!(screen.contains("Agent t4"), "{screen}");

    assert!(app.execute_slash_command("/trace close", false));
    assert!(!app.is_trace_inspector_visible());

    // MANAGE 't' toggles TraceInspector for selected/active thread.
    app.set_focus(FocusedPane::Tree);
    assert!(app.handle_key_event(KeyEvent::new(KeyCode::Char('t'), KeyModifiers::NONE)));
    assert!(app.is_trace_inspector_visible());
    assert!(app.handle_key_event(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)));
    assert!(!app.is_trace_inspector_visible());

    // WRITE Ctrl+Shift+T toggles TraceInspector cleanly.
    app.set_focus(FocusedPane::Composer);
    assert_eq!(
        app.ui_prefs
            .keymap
            .chords_for(BindableAction::ToggleTrace)
            .len(),
        1
    );
    assert!(app.handle_key_event(KeyEvent::new(
        KeyCode::Char('T'),
        KeyModifiers::CONTROL | KeyModifiers::SHIFT
    )));
    assert!(app.is_trace_inspector_visible());
}

#[test]
fn trace_waterfall_streams_folds_drills_down_links_osc8_copies_and_jumps_to_subagent() {
    let clipboard = Arc::new(RecordingClipboard::default());
    let mut services = TuiServices::default();
    services.clipboard = clipboard.clone();
    let mut app = App::with_services(services);
    apply_hydrated_session(
        &mut app,
        &HydratedSession {
            active_thread_id: "t1".to_string(),
            threads: vec![HydratedThread {
                id: "t1".to_string(),
                title: "Trace Session".to_string(),
                agent_provider: Some("claude".to_string()),
                ..HydratedThread::default()
            }],
        },
    );

    let overlay = ScreenLinkOverlay::new();
    app.interaction.screen_link_overlay = Some(overlay.clone());
    app.open_trace_inspector("t1");
    app.apply_execution_spans_loaded("t1", sample_two_turn_spans());

    // Live ExecutionSpanUpdated adds another tool onto tr-2 while open.
    let mut live_tool = span(
        "tool:live",
        "tr-2",
        Some("turn:2"),
        SpanKind::Tool,
        "CargoTest",
        SpanPhase::Running,
        14_000,
        None,
    );
    live_tool.summary = Some("cargo test -p grein-core".to_string());
    apply_engine_event(
        &mut app,
        TuiEngineEvent::ExecutionSpanUpdated {
            thread_id: "t1".to_string(),
            span: Box::new(live_tool),
        },
    );

    let spy = Osc8Backend::new(SpyOscBackend::new(120, 32), overlay.clone(), true);
    let mut osc_term = Terminal::new(spy).unwrap();
    osc_term.draw(|f| render_mut(f, &mut app)).unwrap();
    let mut test_term = Terminal::new(TestBackend::new(120, 32)).unwrap();
    draw_frame_mut(&mut test_term, &mut app).unwrap();
    let initial_screen = render_text(&test_term);
    assert!(initial_screen.contains("Turn #2"), "{initial_screen}");
    assert!(initial_screen.contains("Read(1)"), "{initial_screen}");
    assert!(initial_screen.contains("CargoTest"), "{initial_screen}");

    // Navigate down to Subagent row (row 1), expand it with Right, and also expand older Turn #1.
    app.handle_key_event(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    app.handle_key_event(KeyEvent::new(KeyCode::Right, KeyModifiers::NONE));
    // Move past expanded child, Wait, and live tool to Turn #1 header and expand it.
    app.handle_key_event(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE)); // sa-tool-1
    app.handle_key_event(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE)); // Wait: Bash
                                                                            // Open drilldown card on Wait: Bash (16 detail lines truncated + clickable file:// link).
    app.handle_key_event(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    draw_frame_mut(&mut test_term, &mut app).unwrap();
    osc_term.draw(|f| render_mut(f, &mut app)).unwrap();

    let drill_screen = render_text(&test_term);
    assert!(drill_screen.contains("+4 more lines"), "{drill_screen}");
    assert!(
        drill_screen.contains("file:///repo/Cargo.toml"),
        "{drill_screen}"
    );
    let emitted = osc_term.backend().inner().stream_str();
    assert!(
        !emitted.contains("\x1b]8;;file:///repo/Cargo.toml\x1b\\"),
        "{emitted:?}"
    );

    // Plain single left-click on file:// link does not auto-open (CRIT-19 default-deny).
    app.pending_actions.clear();
    let (col, row) = find_row_col(&drill_screen, "file:///repo/Cargo.toml")
        .expect("clickable file link in drilldown card");
    app.handle_mouse_event(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: col + 2,
        row,
        modifiers: KeyModifiers::NONE,
    });
    app.handle_mouse_event(MouseEvent {
        kind: MouseEventKind::Up(MouseButton::Left),
        column: col + 2,
        row,
        modifiers: KeyModifiers::NONE,
    });
    assert!(!app
        .pending_actions
        .iter()
        .any(|a| matches!(a, AppAction::OpenLink { .. })));

    // 'y' copies full untruncated detail (all 16 lines) to clipboard.
    app.handle_key_event(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE));
    let copied = clipboard.copied.lock().unwrap().last().cloned().unwrap();
    assert!(copied.contains("full detail line 16"), "{copied}");

    // Navigate back to Subagent row and press 'g' -> exits Trace and opens INSPECT · SUBAGENT ("sa-1").
    app.handle_key_event(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)); // close drilldown
    app.handle_key_event(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE));
    app.handle_key_event(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE));
    app.handle_key_event(KeyEvent::new(KeyCode::Char('g'), KeyModifiers::NONE));
    assert!(!app.is_trace_inspector_visible());
    assert_eq!(
        app.interaction.inspected_subagent,
        Some(("t1".to_string(), "sa-1".to_string()))
    );
}

#[tokio::test]
async fn trace_runner_fetches_spans_and_exports_valid_ndjson_file() {
    let dir = std::env::temp_dir().join(format!("grein-v017-trace-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let export_path = dir.join("out/trace.ndjson");
    let palette_export = format!("trace export {}", export_path.display());

    let engine = Arc::new(TraceEngine {
        spans: Mutex::new(sample_two_turn_spans()),
    });
    let (ev_tx, ev_rx) = mpsc::unbounded_channel();

    tokio::spawn(async move {
        let send_text = |tx: &mpsc::UnboundedSender<Event>, line: &str| {
            for ch in line.chars() {
                let _ = tx.send(Event::Key(KeyEvent::new(
                    KeyCode::Char(ch),
                    KeyModifiers::NONE,
                )));
            }
            let _ = tx.send(Event::Key(KeyEvent::new(
                KeyCode::Enter,
                KeyModifiers::NONE,
            )));
        };

        send_text(&ev_tx, "/:trace");
        tokio::time::sleep(std::time::Duration::from_millis(60)).await;

        let _ = ev_tx.send(Event::Key(KeyEvent::new(
            KeyCode::Char('P'),
            KeyModifiers::CONTROL | KeyModifiers::SHIFT,
        )));
        send_text(&ev_tx, &palette_export);
        tokio::time::sleep(std::time::Duration::from_millis(80)).await;

        let _ = ev_tx.send(Event::Key(KeyEvent::new(
            KeyCode::Char('P'),
            KeyModifiers::CONTROL | KeyModifiers::SHIFT,
        )));
        send_text(&ev_tx, "quit");
    });

    let mut term = Terminal::new(TestBackend::new(100, 24)).unwrap();
    run_with_engine_events_and_services(
        &mut term,
        App::new(),
        engine,
        TuiServices::default(),
        ev_rx,
    )
    .await
    .expect("runner");

    let screen = render_text(&term);
    assert!(screen.contains("INSPECT · TRACE"), "{screen}");
    let raw = std::fs::read_to_string(&export_path).expect("exported ndjson file");
    let decoded = decode_spans_ndjson(&raw).expect("valid grein.span/v1 ndjson");
    assert_eq!(decoded.len(), 6);
    assert_eq!(decoded[0].schema_version, EXECUTION_SPAN_SCHEMA_VERSION);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn single_pane_auto_follow_renders_from_top_so_clicks_align_and_navigation_stays_smooth() {
    let mut app = App::new();
    apply_hydrated_session(
        &mut app,
        &HydratedSession {
            active_thread_id: "t1".to_string(),
            threads: vec![HydratedThread {
                id: "t1".to_string(),
                title: "Scroll Test".to_string(),
                agent_provider: Some("claude".to_string()),
                ..HydratedThread::default()
            }],
        },
    );
    apply_engine_event(
        &mut app,
        TuiEngineEvent::ThreadMetadataUpdated {
            meta: vec![ThreadMeta {
                thread_id: "t1".to_string(),
                cwd: Some("/repo".to_string()),
                agent_provider: Some("claude".to_string()),
                ..ThreadMeta::default()
            }],
        },
    );

    let mut spans = vec![span(
        "turn:1",
        "tr-1",
        None,
        SpanKind::Turn,
        "Turn 1",
        SpanPhase::Completed,
        100,
        Some(2_000),
    )];
    for i in 0..14 {
        let mut t = span(
            &format!("tool:{i}"),
            "tr-1",
            Some("turn:1"),
            SpanKind::Tool,
            &format!("Step{i}"),
            SpanPhase::Completed,
            110 + i * 50,
            Some(150 + i * 50),
        );
        t.file_paths = vec!["crates/grein-tui/src/lib.rs".to_string()];
        spans.push(t);
    }

    app.open_trace_inspector("t1");
    app.apply_execution_spans_loaded("t1", spans);

    let mut term = Terminal::new(TestBackend::new(100, 12)).unwrap();
    draw_frame_mut(&mut term, &mut app).unwrap();

    let trace = app.interaction.trace_inspector.as_ref().unwrap();
    assert!(trace.max_scroll > 0, "expected scrollable waterfall");
    assert_eq!(
        trace.scroll_y, 0,
        "auto_follow must stay at top (scroll_y = 0)"
    );

    // Stepping down to row 1 stays near top rather than jumping to bottom
    app.handle_key_event(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    draw_frame_mut(&mut term, &mut app).unwrap();
    let trace = app.interaction.trace_inspector.as_ref().unwrap();
    assert_eq!(trace.selected_row, 1);
    assert!(trace.scroll_y < trace.max_scroll);

    // Opening drilldown card scrolls it cleanly into view and click hit-testing matches link
    app.handle_key_event(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    draw_frame_mut(&mut term, &mut app).unwrap();
    let screen = render_text(&term);
    let (col, row) = find_row_col(&screen, "file:///repo/crates/grein-tui/src/lib.rs")
        .expect("file:// link visible in drilldown");
    app.pending_actions.clear();
    app.handle_mouse_event(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: col + 2,
        row,
        modifiers: KeyModifiers::NONE,
    });
    app.handle_mouse_event(MouseEvent {
        kind: MouseEventKind::Up(MouseButton::Left),
        column: col + 2,
        row,
        modifiers: KeyModifiers::NONE,
    });
    assert!(!app
        .pending_actions
        .iter()
        .any(|a| matches!(a, AppAction::OpenLink { .. })));
}

#[test]
fn split_mode_trace_close_and_tree_switch_clear_inspector_cleanly() {
    let mut app = seed_four_threads_app();
    app.execute_sidebar_command(":pin t2 1");
    app.switch_thread("t1");

    assert!(app.execute_slash_command("/trace", false));
    assert_eq!(app.interaction.focused_pane, FocusedPane::Transcript);

    // Plain 't' exits TraceInspector and restores Composer focus in split mode
    assert!(app.handle_key_event(KeyEvent::new(KeyCode::Char('t'), KeyModifiers::NONE)));
    assert!(!app.is_trace_inspector_visible());
    assert_eq!(app.interaction.focused_pane, FocusedPane::Composer);

    // 'q' goes to Composer, not quit
    assert!(app.handle_key_event(KeyEvent::new(KeyCode::Char('q'), KeyModifiers::NONE)));
    assert!(!app.should_quit());
    assert_eq!(app.composer.input_buffer, "q");

    // Tree 'j' navigation clears an open TraceInspector
    assert!(app.execute_slash_command("/trace", false));
    assert!(app.is_trace_inspector_visible());
    app.set_focus(FocusedPane::Tree);
    assert!(app.handle_key_event(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::NONE)));
    assert!(!app.is_trace_inspector_visible());
}
