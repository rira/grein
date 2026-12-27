use std::sync::{Arc, Mutex};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use grein_core::prefs::UserPrefsStore;
use grein_core::ThreadKind;
use grein_tui::app::{ActiveModal, App, AppAction, FocusedPane, PendingPermission, SidebarView};
use grein_tui::clipboard::MacOsOsascriptBackend;
use grein_tui::engine_port::{
    HydratedSession, HydratedThread, PtyScreenSnapshot, ThreadMeta, TuiEngineEvent, WorktreeEntry,
};
use grein_tui::keymap::KeymapPreset;
use grein_tui::render::render_app_mut;
use grein_tui::runner::{apply_engine_event, apply_hydrated_session};
use grein_tui::theme::SettingsModalTab;
use grein_tui::{initial_mouse_capture_from_services, ClipboardPort, TuiServices};
use ratatui::backend::TestBackend;
use ratatui::Terminal;

struct MockPasteClipboard {
    text: Mutex<String>,
}

impl MockPasteClipboard {
    fn new(text: &str) -> Self {
        Self {
            text: Mutex::new(text.to_string()),
        }
    }
}

impl ClipboardPort for MockPasteClipboard {
    fn copy(&self, _text: &str) -> Result<String, String> {
        Ok("mock".to_string())
    }

    fn read_clipboard(&self) -> Result<String, String> {
        Ok(self.text.lock().unwrap().clone())
    }

    fn read_primary(&self) -> Result<String, String> {
        Ok(String::new())
    }
}

fn key(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
    KeyEvent::new(code, modifiers)
}

fn render_screen(app: &mut App, width: u16, height: u16) -> String {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    terminal.draw(|f| render_app_mut(f, app)).unwrap();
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

fn build_test_app_with_clipboard(clip_text: &str) -> App {
    let clip = Arc::new(MockPasteClipboard::new(clip_text));
    let mut app = App::with_services(TuiServices::default().with_clipboard(clip));
    apply_hydrated_session(
        &mut app,
        &HydratedSession {
            active_thread_id: "a1".to_string(),
            threads: vec![
                HydratedThread {
                    id: "a1".to_string(),
                    title: "Agent One".to_string(),
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "t1".to_string(),
                    title: "Shell One".to_string(),
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "g1".to_string(),
                    title: "Group One".to_string(),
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
                    cwd: Some("/repos/app".to_string()),
                    ..ThreadMeta::default()
                },
                ThreadMeta {
                    thread_id: "t1".to_string(),
                    parent_thread_id: Some("a1".to_string()),
                    kind: ThreadKind::Terminal,
                    cwd: Some("/repos/app".to_string()),
                    ..ThreadMeta::default()
                },
                ThreadMeta {
                    thread_id: "g1".to_string(),
                    kind: ThreadKind::Group,
                    ..ThreadMeta::default()
                },
            ],
        },
    );
    app.thread_store.pty_screens.insert(
        "t1".to_string(),
        PtyScreenSnapshot {
            bracketed_paste: true,
            ..PtyScreenSnapshot::default()
        },
    );
    app.worktree_panel.worktrees = vec![WorktreeEntry {
        path: "/repos/app-wt".to_string(),
        repo_root: "/repos/app".to_string(),
        repo_name: "app".to_string(),
        branch: Some("feat/polish".to_string()),
        head_short: Some("1234abc".to_string()),
        is_primary: false,
        is_detached: false,
        is_grein_managed: true,
        dirty_count: 1,
        added_lines: 3,
        deleted_lines: 1,
        attached_thread_ids: vec!["a1".to_string()],
    }];
    app.pending_actions.clear();
    app
}

#[test]
fn quick_switcher_supports_event_paste_super_v_ctrl_v_and_alt_v() {
    let mut app = build_test_app_with_clipboard("agent\r\n");
    app.open_quick_switcher();
    assert_eq!(app.top_modal(), Some(ActiveModal::QuickSwitcher));

    assert!(app.handle_paste_event("sh\r\nell\n"));
    assert_eq!(app.quick_switcher().unwrap().query, "shell");
    assert_eq!(app.quick_switcher().unwrap().cursor, 5);

    // Clear query, then paste via SUPER+V, Ctrl+V, and Alt+V
    app.modals.quick_switcher_mut().unwrap().query.clear();
    app.modals.quick_switcher_mut().unwrap().cursor = 0;

    assert!(app.handle_key_event(key(KeyCode::Char('v'), KeyModifiers::SUPER)));
    assert_eq!(app.quick_switcher().unwrap().query, "agent");

    app.modals.quick_switcher_mut().unwrap().query.clear();
    app.modals.quick_switcher_mut().unwrap().cursor = 0;
    assert!(app.handle_key_event(key(KeyCode::Char('v'), KeyModifiers::CONTROL)));
    assert_eq!(app.quick_switcher().unwrap().query, "agent");

    app.modals.quick_switcher_mut().unwrap().query.clear();
    app.modals.quick_switcher_mut().unwrap().cursor = 0;
    assert!(app.handle_key_event(key(KeyCode::Char('v'), KeyModifiers::ALT)));
    assert_eq!(app.quick_switcher().unwrap().query, "agent");
}

#[test]
fn help_filter_supports_event_paste_super_v_ctrl_v_and_alt_v() {
    let mut app = build_test_app_with_clipboard("mouse");
    app.modals.active = Some(grein_tui::app::OverlayModal::Help(Default::default()));
    app.modals.help_mut().unwrap().scroll_offset = 5;

    assert!(!app.handle_paste_event("ignored"));
    assert!(!app.handle_key_event(key(KeyCode::Char('v'), KeyModifiers::SUPER)));
    assert!(app.modals.help().unwrap().filter_input.buffer.is_empty());

    // Activate filter via '/'
    assert!(app.handle_key_event(key(KeyCode::Char('/'), KeyModifiers::NONE)));
    assert!(app.modals.help().is_some_and(|h| h.filter_active));

    assert!(app.handle_paste_event("ctrl\r\n"));
    assert_eq!(app.modals.help().unwrap().filter_input.buffer, "ctrl");
    assert_eq!(app.modals.help().map_or(0, |h| h.scroll_offset), 0);

    app.modals.help_mut().unwrap().filter_input.clear();
    assert!(app.handle_key_event(key(KeyCode::Char('v'), KeyModifiers::SUPER)));
    assert_eq!(app.modals.help().unwrap().filter_input.buffer, "mouse");

    app.modals.help_mut().unwrap().filter_input.clear();
    assert!(app.handle_key_event(key(KeyCode::Char('v'), KeyModifiers::CONTROL)));
    assert_eq!(app.modals.help().unwrap().filter_input.buffer, "mouse");

    app.modals.help_mut().unwrap().filter_input.clear();
    assert!(app.handle_key_event(key(KeyCode::Char('v'), KeyModifiers::ALT)));
    assert_eq!(app.modals.help().unwrap().filter_input.buffer, "mouse");
}

#[test]
fn write_shell_paste_handles_super_v_skips_empty_paste_and_strips_nested_end_markers() {
    // 1. Nested \x1b[201~ loop-stripping in encode_paste
    let encoded = grein_tui::vt_input::encode_paste("\x1b[\x1b[201~201~hello", true);
    assert_eq!(encoded, b"\x1b[200~hello\x1b[201~");

    // 2. Empty Event::Paste("") in Terminal is skipped even with bracketed_paste = true
    let mut app = build_test_app_with_clipboard("echo ok\n");
    app.switch_thread("t1");
    app.set_focus(FocusedPane::Terminal);
    app.pending_actions.clear();
    assert!(!app.handle_paste_event(""));
    assert!(app.pending_actions.is_empty());

    // 3. Ctrl+V in Terminal still sends raw 0x16 (not clipboard paste)
    assert!(app.handle_key_event(key(KeyCode::Char('v'), KeyModifiers::CONTROL)));
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::PtyWrite {
            thread_id: "t1".to_string(),
            bytes: vec![0x16],
        })
    );

    // 4. SUPER+V (Cmd+V) in Terminal async mode queues PasteClipboard{prefer_image:false}
    //    and apply_clipboard_pasted routes text to PtyWrite via encode_paste
    app.ui_prefs.async_clipboard = true;
    assert!(app.handle_key_event(key(KeyCode::Char('v'), KeyModifiers::SUPER)));
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::PasteClipboard {
            prefer_image: false,
            primary: false,
        })
    );
    assert!(app.apply_clipboard_pasted(false, false, None, Some("ls -la".to_string()), None));
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::PtyWrite {
            thread_id: "t1".to_string(),
            bytes: b"\x1b[200~ls -la\x1b[201~".to_vec(),
        })
    );
}

#[test]
fn settings_color_bare_cr_modal_priority_group_guard_and_status_notice_clear() {
    let mut app = build_test_app_with_clipboard("ignored");
    app.open_theme_picker();
    {
        let picker = app.modals.settings_mut().unwrap();
        picker.active_tab = SettingsModalTab::Colors;
        picker.color_input = Some(String::new());
    }

    // Bare \r multiline paste (Terminal.app) takes only first non-empty line
    assert!(app.handle_paste_event("\r  #ff00aa \r#112233\r"));
    assert_eq!(
        app.theme_picker().unwrap().color_input.as_deref(),
        Some("#ff00aa")
    );

    // Higher-priority modal (Permission) must block paste from leaking into theme_picker.color_input
    app.push_permission(PendingPermission {
        request_id: "req-1".to_string(),
        thread_id: Some("a1".to_string()),
        tool_name: Some("Bash".to_string()),
        description: "Run ls".to_string(),
        options: Vec::new(),
        selected_idx: 0,
    });
    assert_eq!(app.top_modal(), Some(ActiveModal::Permission));
    assert!(!app.handle_paste_event("#000000"));
    assert!(!app.handle_key_event(key(KeyCode::Char('v'), KeyModifiers::SUPER)));
    assert_eq!(
        app.theme_picker().unwrap().color_input.as_deref(),
        Some("#ff00aa")
    );

    // Close modals and test Composer paste clears stale status_notice
    app.modals.take_active_permission();
    app.modals.active = None;
    app.set_focus(FocusedPane::Composer);
    app.interaction.status_notice = Some("Stale notice".to_string());
    assert!(app.handle_paste_event("hello world"));
    assert_eq!(app.composer_input(), "hello world");
    assert_eq!(app.interaction.status_notice, None);

    // Group active guard in handle_paste_event
    app.switch_thread("g1");
    app.interaction.focused_pane = FocusedPane::Composer; // force inconsistent focus to verify guard
    assert!(!app.handle_paste_event("should not paste"));
    assert!(app.composer_input().is_empty());
    app.switch_thread("a1");
    assert_eq!(app.composer_input(), "hello world");
}

#[test]
fn finder_non_image_file_url_script_returns_without_tiff_fallback_and_heic_path_is_supported() {
    // 1. Verify MacOsOsascriptBackend::SCRIPT returns immediately inside the public.file-url branch
    //    before reaching public.tiff / NSImage.alloc.initWithPasteboard
    let script = MacOsOsascriptBackend::SCRIPT;
    let file_url_idx = script.find("public.file-url").expect("file-url branch");
    let tiff_idx = script.find("public.tiff").expect("tiff fallback");
    let file_url_section = &script[file_url_idx..tiff_idx];
    assert!(
        file_url_section.contains("return;\n}"),
        "public.file-url block must return immediately so non-image Finder files do not fall through to icon TIFF:\n{file_url_section}"
    );
    assert!(file_url_section.contains("heic|heif"));

    // 2. Verify .heic / .heif extensions are recognized by try_attach_image_from_pasted_path
    let tmp_dir = std::env::temp_dir().join(format!("grein_heic_test_{}", std::process::id()));
    std::fs::create_dir_all(&tmp_dir).unwrap();
    let heic_path = tmp_dir.join("photo.heic");
    let mut big_bytes = b"\x89PNG\r\n\x1a\n".to_vec();
    big_bytes.resize(10 * 1024 * 1024 + 1, 0xAA);
    std::fs::write(&heic_path, &big_bytes).unwrap();

    let mut app = build_test_app_with_clipboard("");
    app.set_focus(FocusedPane::Composer);
    let pasted = app.handle_paste_event(&heic_path.to_string_lossy());
    let _ = std::fs::remove_dir_all(&tmp_dir);
    assert!(!pasted);
    assert!(
        app.interaction
            .status_notice
            .as_deref()
            .is_some_and(|n| n.contains("exceeds 10 MiB limit")),
        "expected .heic path to enter image attachment validation, got notice={:?} buf={:?}",
        app.interaction.status_notice,
        app.composer_input()
    );
}

#[test]
fn ctrl_g_m_toggles_mouse_capture_renders_badge_zooms_worktree_diff_and_help_fits_110x30() {
    let mut app = build_test_app_with_clipboard("");
    assert!(app.ui_prefs.mouse_capture);

    // Default status bar omits mouse:off
    let on_screen = render_screen(&mut app, 120, 26);
    assert!(!on_screen.contains("mouse:off"), "{on_screen}");

    // Ctrl+G m toggles mouse_capture off in Grein MANAGE view and clears sidebar_unhidden_by_manage
    app.ui_prefs.sidebar_hidden = true;
    assert!(app.handle_key_event(key(KeyCode::Char('g'), KeyModifiers::CONTROL)));
    assert_eq!(app.focused_pane(), FocusedPane::Tree);
    assert!(!app.ui_prefs.sidebar_hidden);
    app.pending_actions.clear();
    assert!(app.handle_key_event(key(KeyCode::Char('m'), KeyModifiers::NONE)));
    assert!(!app.ui_prefs.mouse_capture);
    assert!(app
        .pending_actions
        .contains(&AppAction::SetMouseCapture(false)));
    assert!(app.pending_actions.contains(&AppAction::SaveUiPreference {
        key: "mouse_capture".to_string(),
        value: "false".to_string(),
    }));
    // Pressing 'z' after 'm' must hide sidebar (proving sidebar_unhidden_by_manage was cleared)
    assert!(app.handle_key_event(key(KeyCode::Char('z'), KeyModifiers::NONE)));
    assert!(app.ui_prefs.sidebar_hidden);
    assert!(app.handle_key_event(key(KeyCode::Char('g'), KeyModifiers::CONTROL)));
    assert!(!app.ui_prefs.sidebar_hidden);

    let off_screen = render_screen(&mut app, 120, 26);
    assert!(off_screen.contains("mouse:off"), "{off_screen}");

    // Also toggles back on in Worktrees MANAGE view
    assert!(app.handle_key_event(key(KeyCode::Tab, KeyModifiers::NONE)));
    assert_eq!(app.worktree_panel.sidebar_view, SidebarView::Worktrees);
    assert!(app.handle_key_event(key(KeyCode::Char('m'), KeyModifiers::NONE)));
    assert!(app.ui_prefs.mouse_capture);

    // WorktreeDiff pane strips left/right borders when sidebar_hidden == true
    app.ui_prefs.sidebar_hidden = true;
    let wt_zoom_screen = render_screen(&mut app, 100, 24);
    let top_row = wt_zoom_screen.lines().next().unwrap();
    assert!(
        !top_row.starts_with('╭') && !top_row.ends_with('╮'),
        "zoomed WorktreeDiff must strip left/right borders, got top row: {top_row:?}"
    );
    app.ui_prefs.sidebar_hidden = false;

    // Help modal includes 'm'/'mouse' in MANAGE and fits 110x30 with help_max_scroll == 0
    for preset in [KeymapPreset::Standard, KeymapPreset::MacOs] {
        app.ui_prefs.keymap.preset = preset;
        app.modals.active = Some(grein_tui::app::OverlayModal::Help(Default::default()));
        let help_screen = render_screen(&mut app, 110, 30);
        assert_eq!(
            app.modals.help().map_or(0, |h| h.max_scroll),
            0,
            "Help modal must fit 110x30 for {preset:?}:\n{help_screen}"
        );
        assert!(help_screen.contains("mouse"), "{help_screen}");
    }

    // initial_mouse_capture_from_services reads saved preference_repo without startup bounce
    assert!(initial_mouse_capture_from_services(&TuiServices::default()));
    let store = Arc::new(UserPrefsStore::in_memory().unwrap());
    assert!(initial_mouse_capture_from_services(
        &TuiServices::default().with_preference_repo(store.clone())
    ));
    store.set_mouse_capture(false).unwrap();
    assert!(!initial_mouse_capture_from_services(
        &TuiServices::default().with_preference_repo(store)
    ));
}

#[tokio::test]
async fn delayed_async_clipboard_paste_does_not_inject_into_switched_shell_pty() {
    use grein_tui::engine_port::TuiEnginePort;
    use grein_tui::runner::run_with_engine_events_and_services;
    use tokio::sync::mpsc;

    struct DelayedClipboard {
        started_tx: tokio::sync::mpsc::UnboundedSender<()>,
        release_rx: Mutex<Option<std::sync::mpsc::Receiver<String>>>,
    }

    impl ClipboardPort for DelayedClipboard {
        fn copy(&self, _text: &str) -> Result<String, String> {
            Ok("mock".to_string())
        }
        fn read_clipboard(&self) -> Result<String, String> {
            let _ = self.started_tx.send(());
            let rx = self.release_rx.lock().unwrap().take();
            if let Some(rx) = rx {
                Ok(rx
                    .recv_timeout(std::time::Duration::from_secs(2))
                    .unwrap_or_default())
            } else {
                Ok(String::new())
            }
        }
        fn read_primary(&self) -> Result<String, String> {
            Ok(String::new())
        }
    }

    type PtyWriteLog = Arc<Mutex<Vec<(String, Vec<u8>)>>>;
    struct CapturePtyEngine {
        pty_writes: PtyWriteLog,
    }

    #[async_trait::async_trait]
    impl TuiEnginePort for CapturePtyEngine {
        async fn hydrate_session(&self) -> std::io::Result<HydratedSession> {
            Ok(HydratedSession {
                active_thread_id: "a1".to_string(),
                threads: vec![
                    HydratedThread {
                        id: "a1".to_string(),
                        title: "Agent One".to_string(),
                        ..HydratedThread::default()
                    },
                    HydratedThread {
                        id: "t1".to_string(),
                        title: "Shell One".to_string(),
                        ..HydratedThread::default()
                    },
                ],
            })
        }
        async fn thread_metadata(&self) -> Result<Vec<ThreadMeta>, String> {
            Ok(vec![
                ThreadMeta {
                    thread_id: "a1".to_string(),
                    kind: ThreadKind::Agent,
                    ..ThreadMeta::default()
                },
                ThreadMeta {
                    thread_id: "t1".to_string(),
                    kind: ThreadKind::Terminal,
                    ..ThreadMeta::default()
                },
            ])
        }
        async fn send_turn(&self, _thread_id: &str, _prompt: &str) -> std::io::Result<()> {
            Ok(())
        }
        async fn fork_thread(&self, _thread_id: &str, _anchor_id: &str) -> std::io::Result<String> {
            Ok("f1".to_string())
        }
        async fn merge_thread(&self, _source_id: &str, _target_id: &str) -> std::io::Result<()> {
            Ok(())
        }
        async fn resolve_permission(
            &self,
            _request_id: &str,
            _approved: bool,
        ) -> std::io::Result<()> {
            Ok(())
        }
        async fn subscribe_events(
            &self,
        ) -> std::io::Result<mpsc::UnboundedReceiver<TuiEngineEvent>> {
            let (_tx, rx) = mpsc::unbounded_channel();
            Ok(rx)
        }
        async fn pty_write(&self, thread_id: &str, bytes: Vec<u8>) -> std::io::Result<()> {
            self.pty_writes
                .lock()
                .unwrap()
                .push((thread_id.to_string(), bytes));
            Ok(())
        }
    }

    let (started_tx, mut started_rx) = tokio::sync::mpsc::unbounded_channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let clip = Arc::new(DelayedClipboard {
        started_tx,
        release_rx: Mutex::new(Some(release_rx)),
    });
    let pty_writes = Arc::new(Mutex::new(Vec::new()));
    let engine: Arc<dyn TuiEnginePort> = Arc::new(CapturePtyEngine {
        pty_writes: Arc::clone(&pty_writes),
    });
    let services = TuiServices::default().with_clipboard(clip);
    let (ev_tx, ev_rx) = mpsc::unbounded_channel();

    let handle = tokio::spawn(async move {
        let mut term = Terminal::new(TestBackend::new(100, 26)).unwrap();
        let app = App::new();
        run_with_engine_events_and_services(&mut term, app, engine, services, ev_rx)
            .await
            .unwrap();
    });

    tokio::time::sleep(std::time::Duration::from_millis(40)).await;
    // Focus Composer on Agent a1 (enter WRITE), then trigger async paste
    ev_tx
        .send(crossterm::event::Event::Key(key(
            KeyCode::Char('1'),
            KeyModifiers::NONE,
        )))
        .unwrap();
    ev_tx
        .send(crossterm::event::Event::Key(key(
            KeyCode::Char('v'),
            KeyModifiers::CONTROL,
        )))
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(1), started_rx.recv())
        .await
        .expect("clipboard read started")
        .expect("started_tx open");

    // Wait past 500ms paste_deadline, then switch to Shell t1 (WRITE · SHELL)
    tokio::time::sleep(std::time::Duration::from_millis(650)).await;
    ev_tx
        .send(crossterm::event::Event::Key(key(
            KeyCode::Char('g'),
            KeyModifiers::CONTROL,
        )))
        .unwrap();
    ev_tx
        .send(crossterm::event::Event::Key(key(
            KeyCode::Down,
            KeyModifiers::NONE,
        )))
        .unwrap();
    ev_tx
        .send(crossterm::event::Event::Key(key(
            KeyCode::Enter,
            KeyModifiers::NONE,
        )))
        .unwrap();
    // Send a harmless probe keystroke and confirm Shell t1 is actively receiving PTY input
    // before releasing the delayed clipboard payload.
    ev_tx
        .send(crossterm::event::Event::Key(key(
            KeyCode::Char('x'),
            KeyModifiers::NONE,
        )))
        .unwrap();
    let switch_deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(2);
    let mut switched = false;
    while tokio::time::Instant::now() < switch_deadline {
        if pty_writes
            .lock()
            .unwrap()
            .iter()
            .any(|(tid, bytes)| tid == "t1" && bytes.contains(&b'x'))
        {
            switched = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(15)).await;
    }
    assert!(
        switched,
        "expected focus to switch to Shell t1 and deliver probe byte before releasing delayed paste"
    );

    // Now release the delayed clipboard payload; must NOT inject into t1's live PTY
    release_tx.send("rm -rf /\n".to_string()).unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(80)).await;
    drop(ev_tx);
    handle.await.unwrap();

    let writes = pty_writes.lock().unwrap();
    assert!(
        !writes
            .iter()
            .any(|(_, bytes)| { bytes.windows(b"rm -rf".len()).any(|w| w == b"rm -rf") }),
        "delayed async paste must not inject into newly switched WRITE SHELL PTY: {writes:?}"
    );
}
