use std::io;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use crossterm::event::{
    Event, KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use grein_core::ThreadKind;
use grein_tui::app::{ActiveModal, App, AppAction, FocusedPane, SideQuestionExchange};
use grein_tui::engine_port::{
    HydratedSession, HydratedThread, HydratedTurn, SideQuestionContextMode, ThreadMeta,
    TuiEngineEvent, TuiEnginePort,
};
use grein_tui::link_opener::providers::OsLinkOpener;
use grein_tui::link_opener::{
    prepare_link_target, LinkOpenerPort, NoopLinkOpener, ValidatedLinkTarget,
};
use grein_tui::runner::{
    apply_engine_event, apply_hydrated_session, draw_frame_mut, run_with_engine_events_and_services,
};
use grein_tui::TuiServices;
use ratatui::backend::TestBackend;
use ratatui::Terminal;
use tokio::sync::mpsc;

#[derive(Default)]
struct RecordingLinkOpener {
    opened: Mutex<Vec<String>>,
    fail_with: Mutex<Option<String>>,
    delay: Option<Duration>,
}

impl RecordingLinkOpener {
    fn new() -> Self {
        Self::default()
    }

    fn failing(message: &str) -> Self {
        Self {
            opened: Mutex::new(Vec::new()),
            fail_with: Mutex::new(Some(message.to_string())),
            delay: None,
        }
    }

    fn slow(delay: Duration) -> Self {
        Self {
            opened: Mutex::new(Vec::new()),
            fail_with: Mutex::new(None),
            delay: Some(delay),
        }
    }

    fn opened_urls(&self) -> Vec<String> {
        self.opened.lock().expect("opened lock").clone()
    }
}

impl LinkOpenerPort for RecordingLinkOpener {
    fn open_url(&self, url: &str) -> io::Result<()> {
        if let Some(delay) = self.delay {
            std::thread::sleep(delay);
        }
        self.opened
            .lock()
            .expect("opened lock")
            .push(url.to_string());
        if let Some(ref msg) = *self.fail_with.lock().expect("fail_with lock") {
            return Err(io::Error::other(msg.clone()));
        }
        Ok(())
    }
}

struct MinimalEngine;

#[async_trait::async_trait]
impl TuiEnginePort for MinimalEngine {
    async fn hydrate_session(&self) -> io::Result<HydratedSession> {
        Ok(HydratedSession {
            active_thread_id: "a1".to_string(),
            threads: vec![HydratedThread {
                id: "a1".to_string(),
                title: "Main".to_string(),
                custom_name: None,
                turns: vec![HydratedTurn {
                    id: "turn-1".to_string(),
                    role: "Assistant".to_string(),
                    content: "Check [docs](https://example.com/docs) please.".to_string(),
                }],
                agent_provider: None,
                ..HydratedThread::default()
            }],
        })
    }

    async fn send_turn(&self, _thread_id: &str, _prompt: &str) -> io::Result<()> {
        Ok(())
    }

    async fn fork_thread(&self, _thread_id: &str, _anchor_id: &str) -> io::Result<String> {
        Ok("a2".to_string())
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

fn mouse_ev(kind: MouseEventKind, column: u16, row: u16, modifiers: KeyModifiers) -> MouseEvent {
    MouseEvent {
        kind,
        column,
        row,
        modifiers,
    }
}

fn build_agent_app(content: &str) -> App {
    let mut app = App::new();
    apply_hydrated_session(
        &mut app,
        &HydratedSession {
            active_thread_id: "a1".to_string(),
            threads: vec![
                HydratedThread {
                    id: "a1".to_string(),
                    title: "Agent One".to_string(),
                    custom_name: None,
                    agent_provider: Some("agy".to_string()),
                    turns: vec![HydratedTurn {
                        id: "t-1".to_string(),
                        role: "Assistant".to_string(),
                        content: content.to_string(),
                    }],
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "a2".to_string(),
                    title: "Agent Two".to_string(),
                    custom_name: None,
                    agent_provider: Some("agy".to_string()),
                    turns: vec![HydratedTurn {
                        id: "t-2".to_string(),
                        role: "Assistant".to_string(),
                        content: "Second pane text alpha beta".to_string(),
                    }],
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
                    thread_id: "a1".to_string(),
                    kind: ThreadKind::Agent,
                    cwd: Some("/repos/grein".to_string()),
                    agent_provider: Some("agy".to_string()),
                    ..ThreadMeta::default()
                },
                ThreadMeta {
                    thread_id: "a2".to_string(),
                    kind: ThreadKind::Agent,
                    cwd: Some("/repos/grein".to_string()),
                    agent_provider: Some("agy".to_string()),
                    ..ThreadMeta::default()
                },
            ],
        },
    );
    app.set_focus(FocusedPane::Composer);
    app.pending_actions.clear();
    app
}

#[test]
fn link_opener_port_validates_and_normalizes_targets() {
    assert_eq!(
        prepare_link_target("HTTPS://Example.org/path?a=1#frag").unwrap(),
        ValidatedLinkTarget::Url("https://Example.org/path?a=1#frag".to_string())
    );
    assert_eq!(
        prepare_link_target("mailto:team@example.org").unwrap(),
        ValidatedLinkTarget::Url("mailto:team@example.org".to_string())
    );
    assert!(prepare_link_target("file:///tmp/my%20dir/mod.rs#L10-L20").is_err());

    assert!(prepare_link_target("javascript:alert(1)").is_err());
    assert!(prepare_link_target("file://remote.host/etc/passwd").is_err());
    assert!(prepare_link_target("https://example.org/\x07").is_err());

    let noop = NoopLinkOpener;
    assert!(noop.open_url("https://example.org").is_ok());
    assert!(noop.open_url("javascript:alert(1)").is_err());

    let os = OsLinkOpener;
    assert!(os.open_url("javascript:alert(1)").is_err());
}

#[tokio::test]
async fn tui_services_new_with_link_opener_dispatches_multiple_links() {
    let opener = Arc::new(RecordingLinkOpener::new());
    let services = TuiServices::new(
        Arc::new(grein_tui::clipboard::ChainedClipboardDriver::default()),
        Arc::new(grein_tui::pager::DefaultPagerRunner::new()),
    )
    .with_link_opener(opener.clone());
    let engine: Arc<dyn TuiEnginePort> = Arc::new(MinimalEngine);
    let mut terminal = Terminal::new(TestBackend::new(90, 24)).unwrap();
    let (key_tx, key_rx) = mpsc::unbounded_channel();

    let mut app = App::new();
    app.pending_actions.push_back(AppAction::OpenLink {
        url: "mailto:dev@example.com".to_string(),
    });
    app.pending_actions.push_back(AppAction::OpenLink {
        url: "file:///tmp/demo.rs#L10".to_string(),
    });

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
    drop(key_tx);

    run_with_engine_events_and_services(&mut terminal, app, engine, services, key_rx)
        .await
        .unwrap();

    assert_eq!(
        opener.opened_urls(),
        vec![
            "mailto:dev@example.com".to_string(),
            "file:///tmp/demo.rs#L10".to_string()
        ]
    );
}

#[tokio::test]
async fn runner_dispatches_open_link_via_injected_port_without_blocking() {
    let opener = Arc::new(RecordingLinkOpener::slow(Duration::from_millis(25)));
    let services = TuiServices::default().with_link_opener(opener.clone());
    let engine: Arc<dyn TuiEnginePort> = Arc::new(MinimalEngine);
    let mut terminal = Terminal::new(TestBackend::new(90, 24)).unwrap();
    let (key_tx, key_rx) = mpsc::unbounded_channel();

    let mut app = App::new();
    app.pending_actions.push_back(AppAction::OpenLink {
        url: "https://example.com/docs".to_string(),
    });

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
    drop(key_tx);

    run_with_engine_events_and_services(&mut terminal, app, engine, services, key_rx)
        .await
        .unwrap();

    assert_eq!(
        opener.opened_urls(),
        vec!["https://example.com/docs".to_string()]
    );
}

#[tokio::test]
async fn runner_reports_open_link_error_as_status_notice_without_corrupting_thread() {
    let opener = Arc::new(RecordingLinkOpener::failing("xdg-open missing"));
    let services = TuiServices::default().with_link_opener(opener.clone());
    let engine: Arc<dyn TuiEnginePort> = Arc::new(MinimalEngine);
    let mut terminal = Terminal::new(TestBackend::new(100, 24)).unwrap();
    let (key_tx, key_rx) = mpsc::unbounded_channel();

    let mut app = App::new();
    app.pending_actions.push_back(AppAction::OpenLink {
        url: "https://example.com/broken".to_string(),
    });

    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(80)).await;
        let _ = key_tx.send(Event::Key(KeyEvent::new(
            KeyCode::Char('g'),
            KeyModifiers::CONTROL,
        )));
        let _ = key_tx.send(Event::Key(KeyEvent::new(
            KeyCode::Char('c'),
            KeyModifiers::CONTROL,
        )));
    });

    run_with_engine_events_and_services(&mut terminal, app, engine, services, key_rx)
        .await
        .unwrap();

    assert_eq!(
        opener.opened_urls(),
        vec!["https://example.com/broken".to_string()]
    );
    let screen = render_screen(&terminal);
    assert!(
        screen.contains("Open link failed: xdg-open missing"),
        "expected status notice in rendered screen:\n{screen}"
    );
    assert!(
        !screen.contains("Error: xdg-open missing"),
        "open-link failure must not inject turn Error into transcript:\n{screen}"
    );
}

#[test]
fn single_pane_drag_double_triple_and_modified_clicks_never_open_links() {
    let mut app = build_agent_app("Alpha beta gamma delta");
    let mut terminal = Terminal::new(TestBackend::new(110, 26)).unwrap();
    draw_frame_mut(&mut terminal, &mut app).unwrap();
    app.pending_actions.clear();

    let screen = render_screen(&terminal);
    let (col, row) = find_row_col(&screen, "Alpha beta").expect("Alpha beta visible");

    // 1) Drag away and drag back to press cell -> drag_moved stays true, selection copied, no OpenLink
    app.handle_mouse_event(mouse_ev(
        MouseEventKind::Down(MouseButton::Left),
        col,
        row,
        KeyModifiers::NONE,
    ));
    app.handle_mouse_event(mouse_ev(
        MouseEventKind::Drag(MouseButton::Left),
        col + 4,
        row,
        KeyModifiers::NONE,
    ));
    app.handle_mouse_event(mouse_ev(
        MouseEventKind::Up(MouseButton::Left),
        col,
        row,
        KeyModifiers::NONE,
    ));
    assert!(
        app.interaction
            .pane_selection
            .as_ref()
            .is_some_and(|s| s.drag_moved),
        "drag away and release at press cell must still be marked drag_moved"
    );
    assert!(!app
        .pending_actions
        .iter()
        .any(|a| matches!(a, AppAction::OpenLink { .. })));

    // 2) Shift-modified click -> clears last_click_info and never queues OpenLink
    app.clear_pane_selection();
    app.handle_mouse_event(mouse_ev(
        MouseEventKind::Down(MouseButton::Left),
        col,
        row,
        KeyModifiers::SHIFT,
    ));
    assert!(app.interaction.last_click_info.is_none());
    app.handle_mouse_event(mouse_ev(
        MouseEventKind::Up(MouseButton::Left),
        col,
        row,
        KeyModifiers::NONE,
    ));
    assert!(!app
        .pending_actions
        .iter()
        .any(|a| matches!(a, AppAction::OpenLink { .. })));

    // 3) Double and triple click -> selects word/line, never queues OpenLink
    app.clear_pane_selection();
    for _ in 0..3 {
        app.handle_mouse_event(mouse_ev(
            MouseEventKind::Down(MouseButton::Left),
            col + 1,
            row,
            KeyModifiers::NONE,
        ));
        app.handle_mouse_event(mouse_ev(
            MouseEventKind::Up(MouseButton::Left),
            col + 1,
            row,
            KeyModifiers::NONE,
        ));
    }
    assert!(app
        .interaction
        .pane_selection
        .as_ref()
        .is_some_and(|s| s.selected_text.is_some()));
    assert!(!app
        .pending_actions
        .iter()
        .any(|a| matches!(a, AppAction::OpenLink { .. })));
}

#[test]
fn split_pane_and_side_question_modal_click_release_guards_prevent_spurious_open_link() {
    let mut app = build_agent_app("First pane content here");
    app.execute_sidebar_command(":pin a2 1");

    let mut terminal = Terminal::new(TestBackend::new(120, 28)).unwrap();
    draw_frame_mut(&mut terminal, &mut app).unwrap();
    app.pending_actions.clear();

    // Active thread is still a1 (stage), pinned Slot1 has a2 ("Second pane text alpha beta").
    // Focus a2 first or click a1 while a2 is active. Let's focus Slot1 (a2) first, redraw, then click a1.
    let screen = render_screen(&terminal);
    let (col_a2, row_a2) =
        find_row_col(&screen, "Second pane").expect("Second pane visible in split");
    app.handle_mouse_event(mouse_ev(
        MouseEventKind::Down(MouseButton::Left),
        col_a2,
        row_a2,
        KeyModifiers::NONE,
    ));
    app.handle_mouse_event(mouse_ev(
        MouseEventKind::Up(MouseButton::Left),
        col_a2,
        row_a2,
        KeyModifiers::NONE,
    ));
    assert_eq!(app.thread_store.active_thread_id, "a2");
    draw_frame_mut(&mut terminal, &mut app).unwrap();

    let screen = render_screen(&terminal);
    let (col, row) = find_row_col(&screen, "First pane").expect("First pane visible in split");

    // Plain single click in split pane focuses that slot and does not crash or emit spurious OpenLink
    app.handle_mouse_event(mouse_ev(
        MouseEventKind::Down(MouseButton::Left),
        col,
        row,
        KeyModifiers::NONE,
    ));
    app.handle_mouse_event(mouse_ev(
        MouseEventKind::Up(MouseButton::Left),
        col,
        row,
        KeyModifiers::NONE,
    ));
    assert_eq!(app.thread_store.active_thread_id, "a1");
    assert!(!app
        .pending_actions
        .iter()
        .any(|a| matches!(a, AppAction::OpenLink { .. })));

    // Side question (/btw) modal: drag selection & modified click never emit OpenLink
    app.open_side_question_modal(SideQuestionContextMode::Btw, None);
    app.modals.side_question_mut().unwrap().exchanges = vec![SideQuestionExchange {
        question: "What is this?".to_string(),
        thought: String::new(),
        answer: "See docs at https://example.com for details.".to_string(),
        error: None,
    }];
    draw_frame_mut(&mut terminal, &mut app).unwrap();
    let hit = app
        .interaction
        .side_question_modal_hit_map
        .clone()
        .expect("side question hit map");

    let bx = hit.body_area.x + 1;
    let by = hit.body_area.y;
    app.handle_mouse_event(mouse_ev(
        MouseEventKind::Down(MouseButton::Left),
        bx,
        by,
        KeyModifiers::NONE,
    ));
    app.handle_mouse_event(mouse_ev(
        MouseEventKind::Drag(MouseButton::Left),
        bx + 5,
        by,
        KeyModifiers::NONE,
    ));
    app.handle_mouse_event(mouse_ev(
        MouseEventKind::Up(MouseButton::Left),
        bx + 5,
        by,
        KeyModifiers::NONE,
    ));
    assert!(app
        .interaction
        .pane_selection
        .as_ref()
        .is_some_and(|s| s.selected_text.is_some()));
    assert!(!app
        .pending_actions
        .iter()
        .any(|a| matches!(a, AppAction::OpenLink { .. })));

    // Plain non-drag click directly on the rendered bare URL inside /btw modal DOES queue OpenLink!
    let (url_col, url_row) = find_row_col(&render_screen(&terminal), "https://example.com")
        .expect("bare URL visible in /btw modal");
    app.handle_mouse_event(mouse_ev(
        MouseEventKind::Down(MouseButton::Left),
        url_col + 2,
        url_row,
        KeyModifiers::NONE,
    ));
    app.handle_mouse_event(mouse_ev(
        MouseEventKind::Up(MouseButton::Left),
        url_col + 2,
        url_row,
        KeyModifiers::NONE,
    ));
    assert!(app.pending_actions.iter().any(|a| matches!(
        a,
        AppAction::OpenLink { url } if url == "https://example.com"
    )));
    app.pending_actions.clear();
    app.modals.active = None;

    // Full Markdown rendering end-to-end: [label](https://...), bare URL with balanced parens,
    // file://#L... link, and rejected javascript: link.
    app.thread_store.active_thread_id = "a1".to_string();
    app.thread_store.active_transcript_md = concat!(
        "## Assistant\n",
        "Check [Grein Docs](https://grein.dev/docs), bare https://example.org/wiki/Rust_(lang), ",
        "[source](file:///tmp/demo.rs#L10-L20), and [bad](javascript:alert(1)).\n",
    )
    .to_string();
    app.render_cache.invalidate();
    draw_frame_mut(&mut terminal, &mut app).unwrap();
    let md_screen = render_screen(&terminal);

    // 1. Click on [Grein Docs]
    let (dc, dr) = find_row_col(&md_screen, "Grein Docs").expect("Grein Docs visible");
    app.handle_mouse_event(mouse_ev(
        MouseEventKind::Down(MouseButton::Left),
        dc + 1,
        dr,
        KeyModifiers::NONE,
    ));
    app.handle_mouse_event(mouse_ev(
        MouseEventKind::Up(MouseButton::Left),
        dc + 1,
        dr,
        KeyModifiers::NONE,
    ));
    assert!(app.pending_actions.iter().any(|a| matches!(
        a,
        AppAction::OpenLink { url } if url == "https://grein.dev/docs"
    )));
    app.pending_actions.clear();

    // 2. Click on trailing closing ')' of bare URL with balanced parens
    let (bc, br) =
        find_row_col(&md_screen, "https://example.org/wiki/Rust_(lang)").expect("bare URL visible");
    let end_col = bc + ("https://example.org/wiki/Rust_(lang)".len() - 1) as u16;
    app.handle_mouse_event(mouse_ev(
        MouseEventKind::Down(MouseButton::Left),
        end_col,
        br,
        KeyModifiers::NONE,
    ));
    app.handle_mouse_event(mouse_ev(
        MouseEventKind::Up(MouseButton::Left),
        end_col,
        br,
        KeyModifiers::NONE,
    ));
    assert!(app.pending_actions.iter().any(|a| matches!(
        a,
        AppAction::OpenLink { url } if url == "https://example.org/wiki/Rust_(lang)"
    )));
    app.pending_actions.clear();

    // 3. Click on file:// link
    let (fc, fr) = find_row_col(&md_screen, "source").expect("source link visible");
    app.handle_mouse_event(mouse_ev(
        MouseEventKind::Down(MouseButton::Left),
        fc + 1,
        fr,
        KeyModifiers::NONE,
    ));
    app.handle_mouse_event(mouse_ev(
        MouseEventKind::Up(MouseButton::Left),
        fc + 1,
        fr,
        KeyModifiers::NONE,
    ));
    assert!(!app
        .pending_actions
        .iter()
        .any(|a| matches!(a, AppAction::OpenLink { .. })));
    app.pending_actions.clear();

    // 4. Double-click at same coordinate selects word on second click and must NOT open link
    app.handle_mouse_event(mouse_ev(
        MouseEventKind::Down(MouseButton::Left),
        dc + 1,
        dr,
        KeyModifiers::NONE,
    ));
    app.handle_mouse_event(mouse_ev(
        MouseEventKind::Up(MouseButton::Left),
        dc + 1,
        dr,
        KeyModifiers::NONE,
    ));
    app.pending_actions.clear();
    app.handle_mouse_event(mouse_ev(
        MouseEventKind::Down(MouseButton::Left),
        dc + 1,
        dr,
        KeyModifiers::NONE,
    ));
    app.handle_mouse_event(mouse_ev(
        MouseEventKind::Up(MouseButton::Left),
        dc + 1,
        dr,
        KeyModifiers::NONE,
    ));
    assert!(!app
        .pending_actions
        .iter()
        .any(|a| matches!(a, AppAction::OpenLink { .. })));

    // 5. Rejected javascript: link never queues OpenLink
    let (bad_c, bad_r) = find_row_col(&md_screen, "bad").expect("bad text visible");
    app.handle_mouse_event(mouse_ev(
        MouseEventKind::Down(MouseButton::Left),
        bad_c + 1,
        bad_r,
        KeyModifiers::NONE,
    ));
    app.handle_mouse_event(mouse_ev(
        MouseEventKind::Up(MouseButton::Left),
        bad_c + 1,
        bad_r,
        KeyModifiers::NONE,
    ));
    assert!(!app
        .pending_actions
        .iter()
        .any(|a| matches!(a, AppAction::OpenLink { .. })));
}

#[test]
fn single_pane_drag_and_modified_clicks_directly_over_rendered_link_never_open() {
    let mut app = build_agent_app("Open [Grein Docs](https://grein.dev/docs) now.");
    let mut terminal = Terminal::new(TestBackend::new(110, 26)).unwrap();
    draw_frame_mut(&mut terminal, &mut app).unwrap();
    app.pending_actions.clear();

    let screen = render_screen(&terminal);
    let (col, row) = find_row_col(&screen, "Grein Docs").expect("Grein Docs link visible");
    let link_col = col + 2;

    // Baseline: plain single click on the rendered link queues OpenLink
    app.handle_mouse_event(mouse_ev(
        MouseEventKind::Down(MouseButton::Left),
        link_col,
        row,
        KeyModifiers::NONE,
    ));
    app.handle_mouse_event(mouse_ev(
        MouseEventKind::Up(MouseButton::Left),
        link_col,
        row,
        KeyModifiers::NONE,
    ));
    assert!(app.pending_actions.iter().any(|a| matches!(
        a,
        AppAction::OpenLink { url } if url == "https://grein.dev/docs"
    )));
    app.pending_actions.clear();
    app.clear_pane_selection();

    // 1) Drag away from link and release back on the exact link cell -> never opens
    app.handle_mouse_event(mouse_ev(
        MouseEventKind::Down(MouseButton::Left),
        link_col,
        row,
        KeyModifiers::NONE,
    ));
    app.handle_mouse_event(mouse_ev(
        MouseEventKind::Drag(MouseButton::Left),
        link_col + 4,
        row,
        KeyModifiers::NONE,
    ));
    app.handle_mouse_event(mouse_ev(
        MouseEventKind::Up(MouseButton::Left),
        link_col,
        row,
        KeyModifiers::NONE,
    ));
    assert!(app
        .interaction
        .pane_selection
        .as_ref()
        .is_some_and(|s| s.drag_moved));
    assert!(!app
        .pending_actions
        .iter()
        .any(|a| matches!(a, AppAction::OpenLink { .. })));
    app.clear_pane_selection();

    // 2) SHIFT, CONTROL, and ALT clicks directly on the link row/cols -> never open
    for modifier in [
        KeyModifiers::SHIFT,
        KeyModifiers::CONTROL,
        KeyModifiers::ALT,
    ] {
        // Modifier held across Down + Up
        app.handle_mouse_event(mouse_ev(
            MouseEventKind::Down(MouseButton::Left),
            link_col,
            row,
            modifier,
        ));
        assert!(app.interaction.last_click_info.is_none());
        app.handle_mouse_event(mouse_ev(
            MouseEventKind::Up(MouseButton::Left),
            link_col,
            row,
            modifier,
        ));
        assert!(
            !app.pending_actions
                .iter()
                .any(|a| matches!(a, AppAction::OpenLink { .. })),
            "modifier {modifier:?} held across click must not open link"
        );
        app.clear_pane_selection();

        // Modifier held on Down, released before Up
        app.handle_mouse_event(mouse_ev(
            MouseEventKind::Down(MouseButton::Left),
            link_col,
            row,
            modifier,
        ));
        assert!(app.interaction.last_click_info.is_none());
        app.handle_mouse_event(mouse_ev(
            MouseEventKind::Up(MouseButton::Left),
            link_col,
            row,
            KeyModifiers::NONE,
        ));
        assert!(
            !app.pending_actions
                .iter()
                .any(|a| matches!(a, AppAction::OpenLink { .. })),
            "modifier {modifier:?} on mouse down must not open link on release"
        );
        app.clear_pane_selection();
    }
}

#[test]
fn split_pane_unfocused_click_opening_profile_confirm_never_opens_link_underneath() {
    let mut app = App::new();
    apply_hydrated_session(
        &mut app,
        &HydratedSession {
            active_thread_id: "a1".to_string(),
            threads: vec![
                HydratedThread {
                    id: "a1".to_string(),
                    title: "Agent One".to_string(),
                    custom_name: None,
                    agent_provider: Some("agy".to_string()),
                    turns: vec![HydratedTurn {
                        id: "t-1".to_string(),
                        role: "Assistant".to_string(),
                        content: "Primary pane content".to_string(),
                    }],
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "a2".to_string(),
                    title: "Agent Two".to_string(),
                    custom_name: None,
                    agent_provider: Some("agy".to_string()),
                    turns: vec![HydratedTurn {
                        id: "t-2".to_string(),
                        role: "Assistant".to_string(),
                        content: "Visit [Split Link](https://example.com/split) here.".to_string(),
                    }],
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
                    thread_id: "a1".to_string(),
                    kind: ThreadKind::Agent,
                    cwd: Some("/repos/grein".to_string()),
                    agent_provider: Some("agy".to_string()),
                    ..ThreadMeta::default()
                },
                ThreadMeta {
                    thread_id: "a2".to_string(),
                    kind: ThreadKind::Agent,
                    cwd: Some("/repos/grein".to_string()),
                    agent_provider: Some("agy".to_string()),
                    profile_id: Some("isolated".to_string()),
                    profile_prompt_on_enter: true,
                    ..ThreadMeta::default()
                },
            ],
        },
    );
    app.execute_sidebar_command(":pin a2 2");
    app.switch_thread("a1");
    app.split.align_focus_with_active(Some("a1"));
    app.set_focus(FocusedPane::Composer);
    assert_eq!(app.thread_store.active_thread_id, "a1");
    assert_eq!(app.top_modal(), None);
    app.pending_actions.clear();

    let mut terminal = Terminal::new(TestBackend::new(120, 28)).unwrap();
    draw_frame_mut(&mut terminal, &mut app).unwrap();
    let screen = render_screen(&terminal);
    let (col, row) =
        find_row_col(&screen, "Split Link").expect("Split Link visible in pinned pane");

    app.handle_mouse_event(mouse_ev(
        MouseEventKind::Down(MouseButton::Left),
        col + 2,
        row,
        KeyModifiers::NONE,
    ));
    app.handle_mouse_event(mouse_ev(
        MouseEventKind::Up(MouseButton::Left),
        col + 2,
        row,
        KeyModifiers::NONE,
    ));

    assert_eq!(app.top_modal(), Some(ActiveModal::ProfileEnterConfirm));
    assert!(
        !app.pending_actions
            .iter()
            .any(|a| matches!(a, AppAction::OpenLink { .. })),
        "opening ProfileEnterConfirm on unfocused split pane click must not also launch the link underneath"
    );
}

#[tokio::test]
async fn runner_caps_concurrent_in_flight_link_opens() {
    struct GatedLinkOpener {
        gate: Arc<(Mutex<bool>, Condvar)>,
        in_flight: AtomicUsize,
        max_in_flight: AtomicUsize,
        opened: Mutex<Vec<String>>,
    }

    impl LinkOpenerPort for GatedLinkOpener {
        fn open_url(&self, url: &str) -> io::Result<()> {
            let current = self.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
            self.max_in_flight.fetch_max(current, Ordering::SeqCst);
            let (lock, cvar) = &*self.gate;
            let guard = lock.lock().expect("gate lock");
            let _ = cvar.wait_timeout_while(guard, Duration::from_secs(2), |released| !*released);
            self.in_flight.fetch_sub(1, Ordering::SeqCst);
            self.opened
                .lock()
                .expect("opened lock")
                .push(url.to_string());
            Ok(())
        }
    }

    let gate = Arc::new((Mutex::new(false), Condvar::new()));
    let opener = Arc::new(GatedLinkOpener {
        gate: Arc::clone(&gate),
        in_flight: AtomicUsize::new(0),
        max_in_flight: AtomicUsize::new(0),
        opened: Mutex::new(Vec::new()),
    });
    let services = TuiServices::default().with_link_opener(opener.clone());
    let engine: Arc<dyn TuiEnginePort> = Arc::new(MinimalEngine);
    let mut terminal = Terminal::new(TestBackend::new(90, 24)).unwrap();
    let (key_tx, key_rx) = mpsc::unbounded_channel();

    let mut app = App::new();
    for idx in 0..8 {
        app.pending_actions.push_back(AppAction::OpenLink {
            url: format!("https://example.com/item-{idx}"),
        });
    }

    let gate_release = Arc::clone(&gate);
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(50)).await;
        {
            let (lock, cvar) = &*gate_release;
            let mut released = lock.lock().expect("gate lock");
            *released = true;
            cvar.notify_all();
        }
        tokio::time::sleep(Duration::from_millis(40)).await;
        let _ = key_tx.send(Event::Key(KeyEvent::new(
            KeyCode::Char('g'),
            KeyModifiers::CONTROL,
        )));
        let _ = key_tx.send(Event::Key(KeyEvent::new(
            KeyCode::Char('c'),
            KeyModifiers::CONTROL,
        )));
    });

    run_with_engine_events_and_services(&mut terminal, app, engine, services, key_rx)
        .await
        .unwrap();

    let opened_count = opener.opened.lock().expect("opened lock").len();
    assert_eq!(
        opened_count, 4,
        "excess rapid clicks beyond cap must be dropped"
    );
    assert!(opener.max_in_flight.load(Ordering::SeqCst) <= 4);
}
