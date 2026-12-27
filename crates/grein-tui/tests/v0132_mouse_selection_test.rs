use std::collections::BTreeMap;
use std::io;
use std::sync::{Arc, Mutex};

use crossterm::event::{
    Event, KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use grein_core::prefs::UserPrefsStore;
use grein_core::ThreadKind;
use grein_tui::app::{
    palette_command_specs, resolve_composer_arg_candidates, App, AppAction, FocusedPane, ThreadItem,
};
use grein_tui::engine_port::{
    HydratedSession, HydratedThread, PtyCell, PtyMouseEncoding, PtyMouseMode, PtyScreenSnapshot,
    ThreadMeta, TuiEngineEvent, TuiEnginePort, UserPreferencesSnapshot,
};
use grein_tui::keymap::KeymapPreset;
use grein_tui::render::render_app_mut;
use grein_tui::runner::run_with_engine_events_with_mouse_exit;
use grein_tui::split::SlotId;
use grein_tui::terminal::providers::{AppleTerminalProvider, GhosttyProvider};
use grein_tui::theme::SettingsModalTab;
use grein_tui::{ClipboardPort, TuiServices};
use ratatui::backend::{Backend, TestBackend};
use ratatui::text::Span;
use ratatui::Terminal;
use tokio::sync::mpsc;

struct RecordingClipboard {
    copies: Mutex<Vec<String>>,
    osc52_calls: Mutex<Vec<String>>,
    allow_osc52: bool,
    native_backend: &'static str,
}

impl RecordingClipboard {
    fn new(allow_osc52: bool, native_backend: &'static str) -> Self {
        Self {
            copies: Mutex::new(Vec::new()),
            osc52_calls: Mutex::new(Vec::new()),
            allow_osc52,
            native_backend,
        }
    }

    fn copies(&self) -> Vec<String> {
        self.copies.lock().unwrap().clone()
    }

    fn osc52_calls(&self) -> Vec<String> {
        self.osc52_calls.lock().unwrap().clone()
    }
}

impl ClipboardPort for RecordingClipboard {
    fn copy(&self, text: &str) -> Result<String, String> {
        self.copies.lock().unwrap().push(text.to_string());
        Ok(self.native_backend.to_string())
    }

    fn copy_osc52_only(&self, text: &str) -> bool {
        self.osc52_calls.lock().unwrap().push(text.to_string());
        self.allow_osc52
    }

    fn copy_native_only(&self, text: &str) -> Result<String, String> {
        self.copies.lock().unwrap().push(text.to_string());
        Ok(self.native_backend.to_string())
    }

    fn read_clipboard(&self) -> Result<String, String> {
        Ok(String::new())
    }

    fn read_primary(&self) -> Result<String, String> {
        Ok(String::new())
    }
}

fn mouse(kind: MouseEventKind, column: u16, row: u16, modifiers: KeyModifiers) -> MouseEvent {
    MouseEvent {
        kind,
        column,
        row,
        modifiers,
    }
}

fn key(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
    KeyEvent::new(code, modifiers)
}

fn pty_row_from_str(text: &str, total_cols: usize) -> Vec<PtyCell> {
    let mut row = Vec::with_capacity(total_cols);
    for ch in text.chars() {
        let mut buf = [0u8; 4];
        let s = ch.encode_utf8(&mut buf);
        let w = Span::raw(&*s).width();
        row.push(PtyCell {
            contents: s.to_string(),
            ..PtyCell::default()
        });
        if w == 2 {
            row.push(PtyCell {
                contents: String::new(),
                is_wide_continuation: true,
                ..PtyCell::default()
            });
        }
    }
    while row.len() < total_cols {
        row.push(PtyCell::default());
    }
    row
}

fn make_pty_snapshot(
    lines: &[&str],
    rows: u16,
    cols: u16,
    mode: PtyMouseMode,
) -> PtyScreenSnapshot {
    let mut cells = vec![vec![PtyCell::default(); cols as usize]; rows as usize];
    for (r, line) in lines.iter().enumerate() {
        if r >= rows as usize {
            break;
        }
        cells[r] = pty_row_from_str(line, cols as usize);
    }
    PtyScreenSnapshot {
        rows,
        cols,
        cells,
        mouse_protocol_mode: mode,
        mouse_protocol_encoding: PtyMouseEncoding::Sgr,
        ..PtyScreenSnapshot::default()
    }
}

fn buffer_text(term: &Terminal<TestBackend>) -> String {
    let area = term.backend().size().unwrap();
    let buf = term.backend().buffer();
    let mut out = String::new();
    for y in 0..area.height {
        for x in 0..area.width {
            out.push_str(buf[(x, y)].symbol());
        }
        out.push('\n');
    }
    out
}

fn status_row_text(term: &Terminal<TestBackend>) -> String {
    let area = term.backend().size().unwrap();
    let buf = term.backend().buffer();
    let y = area.height - 1;
    (0..area.width).map(|x| buf[(x, y)].symbol()).collect()
}

fn build_terminal_and_agent_app() -> (App, Arc<RecordingClipboard>) {
    let clip = Arc::new(RecordingClipboard::new(true, "pbcopy"));
    let services = TuiServices::default().with_clipboard(clip.clone());
    let mut app = App::with_services(services);
    app.thread_store.threads = vec![
        ThreadItem {
            id: "a1".to_string(),
            title: "Agent One".to_string(),
            custom_name: None,
            anchors: Vec::new(),
        },
        ThreadItem {
            id: "s1".to_string(),
            title: "Shell One".to_string(),
            custom_name: None,
            anchors: Vec::new(),
        },
    ];
    app.thread_store.thread_meta.insert(
        "a1".to_string(),
        ThreadMeta {
            thread_id: "a1".to_string(),
            kind: ThreadKind::Agent,
            ..ThreadMeta::default()
        },
    );
    app.thread_store.thread_meta.insert(
        "s1".to_string(),
        ThreadMeta {
            thread_id: "s1".to_string(),
            kind: ThreadKind::Terminal,
            ..ThreadMeta::default()
        },
    );
    app.thread_store.thread_transcripts.insert(
        "a1".to_string(),
        "## Assistant\n\nselectable_agent_token\n".to_string(),
    );
    app.thread_store.active_thread_id = "a1".to_string();
    app.thread_store.active_transcript_md = app.thread_store.thread_transcripts["a1"].clone();
    app.sync_anchors();
    (app, clip)
}

#[test]
fn mouse_command_and_settings_toggle_persist_and_emit_live_actions() {
    let mut app = App::new();
    assert!(app.ui_prefs.mouse_capture);
    assert!(palette_command_specs()
        .iter()
        .any(|(cmd, _)| *cmd == "mouse"));
    assert_eq!(
        resolve_composer_arg_candidates(&app, "/:mouse "),
        vec!["on".to_string(), "off".to_string()]
    );

    // :mouse toggles on -> off
    app.execute_sidebar_command("mouse");
    assert!(!app.ui_prefs.mouse_capture);
    assert!(app
        .interaction
        .status_notice
        .as_deref()
        .is_some_and(|s| s.contains("Mouse capture OFF")));
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::SetMouseCapture(false))
    );
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::SaveUiPreference {
            key: "mouse_capture".to_string(),
            value: "false".to_string(),
        })
    );

    // :mouse on -> on
    app.submit_composer_prompt("/:mouse on");
    assert!(app.ui_prefs.mouse_capture);
    assert_eq!(
        app.interaction.status_notice.as_deref(),
        Some("Mouse capture ON")
    );
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::SetMouseCapture(true))
    );
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::SaveUiPreference {
            key: "mouse_capture".to_string(),
            value: "true".to_string(),
        })
    );

    // :mouse off -> off
    app.execute_sidebar_command("mouse off");
    assert!(!app.ui_prefs.mouse_capture);
    app.pending_actions.clear();

    // Invalid arg shows usage without changing state
    app.execute_sidebar_command("mouse bogus");
    assert!(!app.ui_prefs.mouse_capture);
    assert_eq!(
        app.interaction.status_notice.as_deref(),
        Some("Usage: :mouse [on|off]")
    );
    assert!(app.pending_actions.is_empty());

    // Settings modal row 9 ("Mouse capture" in Dynamic mode) toggles and stays synced
    app.open_theme_picker_on_tab(SettingsModalTab::Settings);
    for _ in 0..9 {
        app.handle_key_event(key(KeyCode::Down, KeyModifiers::NONE));
    }
    app.handle_key_event(key(KeyCode::Char(' '), KeyModifiers::NONE));
    assert!(app.ui_prefs.mouse_capture);
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::SetMouseCapture(true))
    );
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::SaveUiPreference {
            key: "mouse_capture".to_string(),
            value: "true".to_string(),
        })
    );

    let mut term = Terminal::new(TestBackend::new(90, 26)).unwrap();
    term.draw(|f| render_app_mut(f, &mut app)).unwrap();
    let modal_text = buffer_text(&term);
    assert!(modal_text.contains("[x] Mouse capture"), "{modal_text}");

    // apply_preferences hydrates mouse_capture from ui prefs (defaulting to true)
    let mut ui = BTreeMap::new();
    ui.insert("mouse_capture".to_string(), "false".to_string());
    app.apply_preferences(&UserPreferencesSnapshot {
        ui,
        ..Default::default()
    });
    assert!(!app.ui_prefs.mouse_capture);
}

#[test]
fn single_pane_terminal_drag_from_manage_defers_focus_and_click_focuses() {
    let (mut app, clip) = build_terminal_and_agent_app();
    app.switch_thread("s1");
    app.set_focus(FocusedPane::Tree);

    let mut term = Terminal::new(TestBackend::new(100, 24)).unwrap();
    term.draw(|f| render_app_mut(f, &mut app)).unwrap();
    let term_inner = app.interaction.pane_rects.right_inner.unwrap();
    app.thread_store.pty_screens.insert(
        "s1".to_string(),
        make_pty_snapshot(
            &["echo shell_token_abc"],
            term_inner.height,
            term_inner.width,
            PtyMouseMode::None,
        ),
    );
    term.draw(|f| render_app_mut(f, &mut app)).unwrap();
    app.pending_actions.clear();

    // Drag across Terminal pane while in MANAGE (FocusedPane::Tree) -> keeps focus on Tree!
    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Down(MouseButton::Left),
        term_inner.x + 5,
        term_inner.y,
        KeyModifiers::NONE
    )));
    assert_eq!(app.focused_pane(), FocusedPane::Tree);
    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Drag(MouseButton::Left),
        term_inner.x + 19,
        term_inner.y,
        KeyModifiers::NONE
    )));
    assert_eq!(app.focused_pane(), FocusedPane::Tree);
    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Up(MouseButton::Left),
        term_inner.x + 19,
        term_inner.y,
        KeyModifiers::NONE
    )));
    assert_eq!(
        app.focused_pane(),
        FocusedPane::Tree,
        "dragging to select in Terminal from MANAGE must not steal focus"
    );
    assert!(app.has_copyable_selection());
    assert!(clip.copies().is_empty());

    // Active-selection status hint renders for Standard and MacOs presets, then clears on Esc/Ctrl+C
    app.ui_prefs.keymap.preset = KeymapPreset::Standard;
    term.draw(|f| render_app_mut(f, &mut app)).unwrap();
    let std_bar = status_row_text(&term);
    assert!(
        std_bar.contains("Selection active · Ctrl+Shift+C / Right-click copy · Esc clear"),
        "{std_bar}"
    );

    app.ui_prefs.keymap.preset = KeymapPreset::MacOs;
    term.draw(|f| render_app_mut(f, &mut app)).unwrap();
    let mac_bar = status_row_text(&term);
    assert!(
        mac_bar.contains("Selection active · Cmd+C / Right-click copy · Esc clear"),
        "{mac_bar}"
    );

    // Explicit Ctrl+C copies selection and clears the hint
    assert!(app.handle_key_event(key(KeyCode::Char('c'), KeyModifiers::CONTROL)));
    assert_eq!(clip.copies(), vec!["shell_token_abc".to_string()]);
    assert!(!app.has_copyable_selection());
    term.draw(|f| render_app_mut(f, &mut app)).unwrap();
    let cleared_bar = status_row_text(&term);
    assert!(!cleared_bar.contains("Selection active"), "{cleared_bar}");

    // Clean single-click (Down -> Up at same pos) focuses Terminal on release
    assert_eq!(app.focused_pane(), FocusedPane::Tree);
    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Down(MouseButton::Left),
        term_inner.x + 2,
        term_inner.y,
        KeyModifiers::NONE
    )));
    assert_eq!(
        app.focused_pane(),
        FocusedPane::Tree,
        "Down must defer focus"
    );
    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Up(MouseButton::Left),
        term_inner.x + 2,
        term_inner.y,
        KeyModifiers::NONE
    )));
    assert_eq!(app.focused_pane(), FocusedPane::Terminal);
    assert!(!app.has_copyable_selection());
}

#[test]
fn shift_bypasses_pty_mouse_forwarding_in_single_and_split_panes() {
    let (mut app, clip) = build_terminal_and_agent_app();
    app.switch_thread("s1");
    app.set_focus(FocusedPane::Terminal);

    let mut term = Terminal::new(TestBackend::new(110, 24)).unwrap();
    term.draw(|f| render_app_mut(f, &mut app)).unwrap();
    let term_inner = app.interaction.pane_rects.right_inner.unwrap();
    app.thread_store.pty_screens.insert(
        "s1".to_string(),
        make_pty_snapshot(
            &["echo shift_single_ok"],
            term_inner.height,
            term_inner.width,
            PtyMouseMode::PressRelease,
        ),
    );
    term.draw(|f| render_app_mut(f, &mut app)).unwrap();
    app.pending_actions.clear();

    // 1. Single-pane Shift+Drag bypasses PTY mouse forwarding and selects locally
    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Down(MouseButton::Left),
        term_inner.x + 5,
        term_inner.y,
        KeyModifiers::SHIFT
    )));
    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Drag(MouseButton::Left),
        term_inner.x + 19,
        term_inner.y,
        KeyModifiers::SHIFT
    )));
    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Up(MouseButton::Left),
        term_inner.x + 19,
        term_inner.y,
        KeyModifiers::SHIFT
    )));
    assert!(
        app.pending_actions.is_empty(),
        "Shift+Drag must bypass PTY mouse forwarding: {:?}",
        app.pending_actions
    );
    assert_eq!(
        app.interaction
            .pane_selection
            .as_ref()
            .and_then(|s| s.selected_text.as_deref()),
        Some("shift_single_ok")
    );
    app.clear_pane_selection();

    // 2. Split-pane Shift+Drag also bypasses PTY mouse forwarding
    app.execute_sidebar_command(":pin a1 2");
    app.request_activate_thread("s1", true);
    term.draw(|f| render_app_mut(f, &mut app)).unwrap();
    let s1_hit = app.split.hit_for_slot(SlotId::Slot1).unwrap().clone();
    let s1_inner = s1_hit.content_inner.unwrap();
    app.thread_store.pty_screens.insert(
        "s1".to_string(),
        make_pty_snapshot(
            &["echo shift_split_ok"],
            s1_inner.height,
            s1_inner.width,
            PtyMouseMode::PressRelease,
        ),
    );
    term.draw(|f| render_app_mut(f, &mut app)).unwrap();
    app.pending_actions.clear();

    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Down(MouseButton::Left),
        s1_inner.x + 5,
        s1_inner.y,
        KeyModifiers::SHIFT
    )));
    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Drag(MouseButton::Left),
        s1_inner.x + 18,
        s1_inner.y,
        KeyModifiers::SHIFT
    )));
    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Up(MouseButton::Left),
        s1_inner.x + 18,
        s1_inner.y,
        KeyModifiers::SHIFT
    )));
    assert!(
        app.pending_actions.is_empty(),
        "Split Shift+Drag must bypass PTY mouse forwarding: {:?}",
        app.pending_actions
    );
    assert_eq!(
        app.interaction
            .pane_selection
            .as_ref()
            .and_then(|s| s.selected_text.as_deref()),
        Some("shift_split_ok")
    );
    assert!(clip.copies().is_empty());
}

#[test]
fn osc52_clipboard_false_gates_osc52_toast_and_uses_native_only() {
    // AppleTerminalProvider has osc52_clipboard: false -> never calls copy_osc52_only or shows "via osc52"
    let apple_clip = Arc::new(RecordingClipboard::new(true, "pbcopy"));
    let mut apple_app = App::with_services(
        TuiServices::default()
            .with_clipboard(apple_clip.clone())
            .with_terminal(Arc::new(AppleTerminalProvider)),
    );
    apple_app.ui_prefs.async_clipboard = true;
    apple_app.thread_store.active_transcript_md = "## Assistant\n\napple_payload\n".to_string();
    apple_app.execute_sidebar_command("copy");
    assert!(apple_clip.osc52_calls().is_empty());
    assert_eq!(
        apple_app.interaction.status_notice.as_deref(),
        Some("Copying last reply (13 chars)...")
    );
    assert_eq!(
        apple_app.pending_actions.pop_front(),
        Some(AppAction::CopyToClipboard {
            kind: "last reply".to_string(),
            text: "apple_payload".to_string(),
            osc52_copied: false,
        })
    );

    // Sync copy on AppleTerminalProvider also uses native only
    apple_app.ui_prefs.async_clipboard = false;
    apple_app.execute_sidebar_command("copy");
    assert!(apple_clip.osc52_calls().is_empty());
    assert_eq!(apple_clip.copies(), vec!["apple_payload".to_string()]);
    assert_eq!(
        apple_app.interaction.status_notice.as_deref(),
        Some("Copied last reply (13 chars) via pbcopy")
    );

    // GhosttyProvider has osc52_clipboard: true -> uses OSC 52 fast path
    let ghostty_clip = Arc::new(RecordingClipboard::new(true, "pbcopy"));
    let mut ghostty_app = App::with_services(
        TuiServices::default()
            .with_clipboard(ghostty_clip.clone())
            .with_terminal(Arc::new(GhosttyProvider)),
    );
    ghostty_app.ui_prefs.async_clipboard = true;
    ghostty_app.thread_store.active_transcript_md = "## Assistant\n\nghostty_payload\n".to_string();
    ghostty_app.execute_sidebar_command("copy");
    assert_eq!(
        ghostty_clip.osc52_calls(),
        vec!["ghostty_payload".to_string()]
    );
    assert_eq!(
        ghostty_app.interaction.status_notice.as_deref(),
        Some("Copied last reply (15 chars) via osc52")
    );
}

#[tokio::test]
async fn runner_hydrates_saved_mouse_capture_false_and_dispatches_live_toggles() {
    struct MockEngine {
        prefs: UserPreferencesSnapshot,
        events_tx: Mutex<Option<mpsc::UnboundedSender<TuiEngineEvent>>>,
    }

    #[async_trait::async_trait]
    impl TuiEnginePort for MockEngine {
        async fn hydrate_session(&self) -> io::Result<HydratedSession> {
            Ok(HydratedSession {
                active_thread_id: "t-1".to_string(),
                threads: vec![HydratedThread {
                    id: "t-1".to_string(),
                    title: "Main".to_string(),
                    custom_name: None,
                    agent_provider: None,
                    turns: Vec::new(),
                    ..HydratedThread::default()
                }],
            })
        }
        async fn send_turn(&self, _thread_id: &str, _prompt: &str) -> io::Result<()> {
            Ok(())
        }
        async fn fork_thread(&self, _thread_id: &str, _anchor_id: &str) -> io::Result<String> {
            Ok("t-2".to_string())
        }
        async fn merge_thread(&self, _source_id: &str, _target_id: &str) -> io::Result<()> {
            Ok(())
        }
        async fn resolve_permission(&self, _request_id: &str, _approved: bool) -> io::Result<()> {
            Ok(())
        }
        async fn subscribe_events(&self) -> io::Result<mpsc::UnboundedReceiver<TuiEngineEvent>> {
            let (tx, rx) = mpsc::unbounded_channel();
            *self.events_tx.lock().unwrap() = Some(tx);
            Ok(rx)
        }
        async fn load_preferences(&self) -> io::Result<UserPreferencesSnapshot> {
            Ok(self.prefs.clone())
        }
    }

    let store = Arc::new(UserPrefsStore::in_memory().unwrap());
    store.set_mouse_capture(false).unwrap();

    let mut ui = BTreeMap::new();
    ui.insert("mouse_capture".to_string(), "false".to_string());
    let engine = Arc::new(MockEngine {
        prefs: UserPreferencesSnapshot {
            ui,
            ..Default::default()
        },
        events_tx: Mutex::new(None),
    });

    let services = TuiServices::default().with_preference_repo(store.clone());
    let app = App::with_services(services);
    let mut terminal = Terminal::new(TestBackend::new(100, 24)).unwrap();
    let (key_tx, key_rx) = mpsc::unbounded_channel::<Event>();

    let calls = Arc::new(Mutex::new(Vec::<bool>::new()));
    let calls_cb = Arc::clone(&calls);
    let cb = Arc::new(move |enabled: bool| {
        calls_cb.lock().unwrap().push(enabled);
        Ok(())
    });

    // Startup saved mouse_capture=false triggers callback(false), then /:mouse on triggers callback(true), then quit
    for ch in "/:mouse on".chars() {
        key_tx
            .send(Event::Key(key(KeyCode::Char(ch), KeyModifiers::NONE)))
            .unwrap();
    }
    key_tx
        .send(Event::Key(key(KeyCode::Enter, KeyModifiers::NONE)))
        .unwrap();
    for ch in "/:quit".chars() {
        key_tx
            .send(Event::Key(key(KeyCode::Char(ch), KeyModifiers::NONE)))
            .unwrap();
    }
    key_tx
        .send(Event::Key(key(KeyCode::Enter, KeyModifiers::NONE)))
        .unwrap();
    drop(key_tx);

    run_with_engine_events_with_mouse_exit(&mut terminal, app, engine, key_rx, Some(cb))
        .await
        .expect("runner should exit cleanly");

    assert_eq!(*calls.lock().unwrap(), vec![false, true]);
}
