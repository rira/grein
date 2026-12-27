use std::io;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
use grein_core::ImageAttachment;
use grein_tui::app::{App, FocusedPane};
use grein_tui::engine_port::{HydratedSession, HydratedThread, TuiEngineEvent, TuiEnginePort};
use grein_tui::render::{render_app, render_app_mut};
use grein_tui::runner::run_with_engine_events;
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::style::Modifier;
use ratatui::Terminal;
use tokio::sync::{mpsc, Notify};
use tokio::time::timeout;

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn ctrl(c: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL)
}

fn type_str(app: &mut App, s: &str) {
    for ch in s.chars() {
        app.handle_key_event(key(KeyCode::Char(ch)));
    }
}

fn buffer_row_text(buf: &Buffer, y: u16, width: u16) -> String {
    (0..width)
        .map(|x| buf[(x, y)].symbol())
        .collect::<Vec<_>>()
        .join("")
}

fn render_screen(terminal: &Terminal<TestBackend>) -> String {
    let buf = terminal.backend().buffer();
    (0..buf.area.height)
        .map(|y| buffer_row_text(buf, y, buf.area.width))
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn composer_renders_grein_prompt_glyph_aligns_cursor_and_handles_tiny_rects() {
    let mut app = App::new();
    app.set_focus(FocusedPane::Composer);
    app.composer.input_buffer = "hello".to_string();
    app.composer.cursor_position = app.composer.input_buffer.len();

    let mut terminal = Terminal::new(TestBackend::new(90, 24)).unwrap();
    terminal.draw(|f| render_app_mut(f, &mut app)).unwrap();
    let screen = render_screen(&terminal);
    assert!(
        !screen.contains(" Composer "),
        "Composer border must not contain literal ' Composer ' title:\n{screen}"
    );

    let c_inner = app
        .interaction
        .pane_rects
        .composer_inner
        .expect("composer_inner");
    let buf = terminal.backend().buffer();
    let prompt_row = buffer_row_text(buf, c_inner.y, 90);
    assert!(
        prompt_row.contains("│ᛇ hello"),
        "expected 'ᛇ ' prompt glyph flush with text start, got: {prompt_row}"
    );
    assert_eq!(buf[(c_inner.x, c_inner.y)].symbol(), "ᛇ");
    assert_eq!(
        buf[(c_inner.x, c_inner.y)].fg,
        app.ui_prefs.theme_palette.accent
    );
    assert!(buf[(c_inner.x, c_inner.y)]
        .modifier
        .contains(Modifier::BOLD));

    let cursor = terminal.get_cursor_position().unwrap();
    assert_eq!(cursor.y, c_inner.y);
    assert_eq!(cursor.x, c_inner.x + 2 + "hello".len() as u16);

    // Unfocused composer dims the 'ᛇ ' glyph to muted without bold
    app.set_focus(FocusedPane::Tree);
    terminal.draw(|f| render_app_mut(f, &mut app)).unwrap();
    let unfocused_cell = &terminal.backend().buffer()[(c_inner.x, c_inner.y)];
    assert_eq!(unfocused_cell.symbol(), "ᛇ");
    assert_eq!(unfocused_cell.fg, app.ui_prefs.theme_palette.muted);
    assert!(!unfocused_cell.modifier.contains(Modifier::BOLD));

    // Attachment chips span full inner.width on row 0, with 'ᛇ ' + text on row 1
    app.set_focus(FocusedPane::Composer);
    app.composer.pending_attachments.push(ImageAttachment {
        mime_type: "image/png".to_string(),
        data_base64: "AAAA".to_string(),
        label: Some("shot.png".to_string()),
    });
    app.composer.input_buffer = "inspect".to_string();
    app.composer.cursor_position = app.composer.input_buffer.len();
    terminal.draw(|f| render_app_mut(f, &mut app)).unwrap();
    let c_inner_att = app
        .interaction
        .pane_rects
        .composer_inner
        .expect("composer_inner");
    let att_buf = terminal.backend().buffer();
    let chip_row = buffer_row_text(att_buf, c_inner_att.y, 90);
    let text_row = buffer_row_text(att_buf, c_inner_att.y + 1, 90);
    assert!(
        chip_row.contains("│[img 1 · PNG"),
        "chips must span full inner width without gutter indent: {chip_row}"
    );
    assert!(
        text_row.contains("│ᛇ inspect"),
        "prompt glyph must align with text row below chips: {text_row}"
    );
    let att_cursor = terminal.get_cursor_position().unwrap();
    assert_eq!(att_cursor.y, c_inner_att.y + 1);
    assert_eq!(att_cursor.x, c_inner_att.x + 2 + "inspect".len() as u16);

    // Tiny rects (including composer inner width <= 3 / total width <= 5) never panic or leak cursor OOB
    for (w, h) in [(1, 6), (3, 6), (5, 8), (20, 4)] {
        let mut tiny_term = Terminal::new(TestBackend::new(w, h)).unwrap();
        tiny_term.draw(|f| render_app(f, &app)).unwrap();
        tiny_term.draw(|f| render_app_mut(f, &mut app)).unwrap();
        let pos = tiny_term.get_cursor_position().unwrap();
        assert!(
            pos.x < w && pos.y < h,
            "cursor {pos:?} must stay within ({w}, {h})"
        );
    }
}

#[test]
fn composer_up_down_cycles_sent_history_stashes_draft_and_avoids_popup_hijack() {
    let mut app = App::new();
    app.set_focus(FocusedPane::Composer);
    app.ui_prefs.sidebar_hidden = true;

    // Submit regular prompt, /:cmd, !cmd, and /:resume
    app.submit_composer_prompt("explain async traits");
    app.submit_composer_prompt("/:help");
    app.submit_composer_prompt("!git status");
    app.submit_composer_prompt("/:resume");
    if app.is_help_active() {
        app.modals.active = None;
    }
    app.modals.active = None;
    app.thread_store.thread_statuses.clear();
    app.pending_actions.clear();

    // Type an unsent draft
    type_str(&mut app, "wip draft");
    assert_eq!(app.composer.input_buffer, "wip draft");
    assert!(!app.composer.composer_history.is_navigating());

    // Cycle Up through newest -> oldest
    assert!(app.handle_key_event(key(KeyCode::Up)));
    assert_eq!(app.composer.input_buffer, "/:resume");
    assert!(!app.has_visible_slash_popup());

    assert!(app.handle_key_event(key(KeyCode::Up)));
    assert_eq!(app.composer.input_buffer, "!git status");
    assert!(
        !app.has_visible_slash_popup(),
        "recalled !cmd must not auto-open shell popup and hijack next Up"
    );
    assert!(app.composer.composer_completion.is_none());

    assert!(app.handle_key_event(key(KeyCode::Up)));
    assert_eq!(app.composer.input_buffer, "/:help");
    assert!(
        !app.has_visible_slash_popup(),
        "recalled /:cmd must not auto-open slash popup and hijack next Up"
    );

    assert!(app.handle_key_event(key(KeyCode::Up)));
    assert_eq!(app.composer.input_buffer, "explain async traits");

    // At oldest entry, Up is a no-op
    assert!(!app.handle_key_event(key(KeyCode::Up)));
    assert_eq!(app.composer.input_buffer, "explain async traits");

    // Cycle Down back to unsent draft
    assert!(app.handle_key_event(key(KeyCode::Down)));
    assert_eq!(app.composer.input_buffer, "/:help");
    assert!(app.handle_key_event(key(KeyCode::Down)));
    assert_eq!(app.composer.input_buffer, "!git status");
    assert!(app.handle_key_event(key(KeyCode::Down)));
    assert_eq!(app.composer.input_buffer, "/:resume");
    assert!(app.handle_key_event(key(KeyCode::Down)));
    assert_eq!(app.composer.input_buffer, "wip draft");
    assert!(!app.composer.composer_history.is_navigating());

    // Down when not navigating is a no-op
    assert!(!app.handle_key_event(key(KeyCode::Down)));
    assert_eq!(app.composer.input_buffer, "wip draft");

    // Editing a recalled /:cmd resets history navigation and re-enables slash popup
    assert!(app.handle_key_event(key(KeyCode::Up))); // /:resume
    assert!(app.handle_key_event(key(KeyCode::Up))); // !git status
    assert!(app.handle_key_event(key(KeyCode::Up))); // /:help
    assert!(app.composer.composer_history.is_navigating());
    assert!(app.handle_key_event(key(KeyCode::Backspace)));
    assert_eq!(app.composer.input_buffer, "/:hel");
    assert!(!app.composer.composer_history.is_navigating());
    assert!(app.has_visible_slash_popup());

    // Ctrl+C clears input and resets history navigation
    app.handle_key_event(key(KeyCode::Esc)); // dismiss popup
    assert!(app.handle_key_event(key(KeyCode::Up)));
    assert!(app.composer.composer_history.is_navigating());
    assert!(app.handle_key_event(ctrl('c')));
    assert!(app.composer.input_buffer.is_empty());
    assert!(!app.composer.composer_history.is_navigating());

    // Multiline Composer buffers preserve normal Up/Down movement before triggering history
    app.submit_composer_prompt("first line\nsecond line");
    app.composer.input_buffer = "draft top\ndraft bottom".to_string();
    app.composer.cursor_position = app.composer.input_buffer.len(); // row 1

    // On row 1, Up moves to row 0 instead of recalling history
    assert!(app.handle_key_event(key(KeyCode::Up)));
    assert_eq!(app.composer_cursor_2d().1, 0);
    assert_eq!(app.composer.input_buffer, "draft top\ndraft bottom");
    assert!(!app.composer.composer_history.is_navigating());

    // Now on row 0, Up recalls multiline history entry with cursor at line_end(0)
    assert!(app.handle_key_event(key(KeyCode::Up)));
    assert_eq!(app.composer.input_buffer, "first line\nsecond line");
    assert_eq!(app.composer_cursor_2d(), (10, 0));

    // Down inside multiline recalled entry moves to row 1 first, then restores draft on next Down
    assert!(app.handle_key_event(key(KeyCode::Down)));
    assert_eq!(app.composer_cursor_2d().1, 1);
    assert_eq!(app.composer.input_buffer, "first line\nsecond line");
    assert!(app.handle_key_event(key(KeyCode::Down)));
    assert_eq!(app.composer.input_buffer, "draft top\ndraft bottom");
    assert_eq!(
        app.composer.cursor_position,
        app.composer.input_buffer.len()
    );
}

struct DelayedAutocompleteEngine {
    started: Arc<Notify>,
    gate: Arc<Notify>,
    fetched: Arc<Mutex<bool>>,
    event_tx: Mutex<Option<mpsc::UnboundedSender<TuiEngineEvent>>>,
}

#[async_trait::async_trait]
impl TuiEnginePort for DelayedAutocompleteEngine {
    async fn hydrate_session(&self) -> io::Result<HydratedSession> {
        Ok(HydratedSession {
            active_thread_id: "t-1".to_string(),
            threads: vec![HydratedThread {
                id: "t-1".to_string(),
                title: "Main".to_string(),
                turns: Vec::new(),
                custom_name: None,
                agent_provider: None,
                ..HydratedThread::default()
            }],
        })
    }

    async fn send_turn(&self, _thread_id: &str, _prompt: &str) -> io::Result<()> {
        Ok(())
    }

    async fn fork_thread(&self, _source_thread_id: &str, _anchor_id: &str) -> io::Result<String> {
        Ok("t-fork".to_string())
    }

    async fn merge_thread(&self, _source_id: &str, _target_id: &str) -> io::Result<()> {
        Ok(())
    }

    async fn resolve_permission(&self, _request_id: &str, _approved: bool) -> io::Result<()> {
        Ok(())
    }

    async fn subscribe_events(&self) -> io::Result<mpsc::UnboundedReceiver<TuiEngineEvent>> {
        let (tx, rx) = mpsc::unbounded_channel();
        *self.event_tx.lock().unwrap() = Some(tx);
        Ok(rx)
    }

    async fn list_recent_user_prompts(&self, _limit: usize) -> io::Result<Vec<String>> {
        self.started.notify_one();
        self.gate.notified().await;
        *self.fetched.lock().unwrap() = true;
        Ok(vec![
            "db recent newest".to_string(),
            "/:help".to_string(),
            "db recent older".to_string(),
        ])
    }
}

#[tokio::test]
async fn fetch_autocomplete_context_seeds_history_without_clobbering_active_recall() {
    let started = Arc::new(Notify::new());
    let gate = Arc::new(Notify::new());
    let fetched = Arc::new(Mutex::new(false));
    let engine = Arc::new(DelayedAutocompleteEngine {
        started: started.clone(),
        gate: gate.clone(),
        fetched: fetched.clone(),
        event_tx: Mutex::new(None),
    });
    let engine_dyn: Arc<dyn TuiEnginePort> = engine;

    let mut initial_app = App::new();
    initial_app.submit_composer_prompt("/:help");
    initial_app.submit_composer_prompt("in-session latest");
    if initial_app.is_help_active() {
        initial_app.modals.active = None;
    }
    initial_app.composer.input_buffer = "live draft".to_string();
    initial_app.composer.cursor_position = initial_app.composer.input_buffer.len();
    initial_app.pending_actions.clear();

    let mut terminal = Terminal::new(TestBackend::new(100, 24)).unwrap();
    let (key_tx, key_rx) = mpsc::unbounded_channel();
    let runner = tokio::spawn(async move {
        run_with_engine_events(&mut terminal, initial_app, engine_dyn, key_rx).await?;
        Ok::<_, io::Error>(terminal)
    });

    // Wait until FetchAutocompleteContext has actually started waiting on gate
    started.notified().await;

    // Enter active history recall (cursor=0 -> "in-session latest") BEFORE DB context resolves
    key_tx.send(Event::Key(key(KeyCode::Up))).unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;

    // Release delayed FetchAutocompleteContext response
    gate.notify_one();
    for _ in 0..50 {
        if *fetched.lock().unwrap() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    tokio::time::sleep(Duration::from_millis(50)).await;

    // Active recall must still show "in-session latest" (not clobbered!)
    // Next Up moves to "/:help", then seeded DB entry "db recent newest"
    key_tx.send(Event::Key(key(KeyCode::Up))).unwrap(); // -> "/:help"
    key_tx.send(Event::Key(key(KeyCode::Up))).unwrap(); // -> "db recent newest"
    tokio::time::sleep(Duration::from_millis(40)).await;

    // Quit cleanly via Ctrl+G then Ctrl+C
    key_tx.send(Event::Key(ctrl('g'))).unwrap();
    key_tx.send(Event::Key(ctrl('c'))).unwrap();
    let terminal = timeout(Duration::from_secs(3), runner)
        .await
        .expect("runner timeout")
        .unwrap()
        .unwrap();

    let screen = render_screen(&terminal);
    assert!(
        screen.contains("db recent newest"),
        "expected seeded DB history entry recalled in Composer:\n{screen}"
    );
}
