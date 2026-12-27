use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crossterm::event::{
    Event, KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use grein_tui::app::{App, AppAction, FocusedPane, PendingPermission, ThreadItem, UnreadBadge};
use grein_tui::clipboard::ClipboardPort;
use grein_tui::engine_port::{
    HydratedSession, HydratedThread, PermissionOption, PtyCell, PtyScreenSnapshot, ThreadMeta,
    TuiEngineEvent, UserPreferencesSnapshot,
};
use grein_tui::runner::{
    apply_engine_event, apply_hydrated_session, draw_frame_mut, handle_event, now_epoch_ms,
};
use grein_tui::terminal::providers::{
    AlacrittyProvider, AppleTerminalProvider, GenericXtermProvider, GhosttyProvider,
    ITerm2Provider, KittyProvider, TmuxProvider, WezTermProvider, ZellijProvider,
};
use grein_tui::terminal::{
    sanitize_notification_text, ColorCapability, KeyboardProtocolPolicy, TerminalAdapter,
    TerminalCapabilities, TerminalEnv, TerminalHint, TerminalKind, TerminalProtocolPlan,
    TerminalSessionOptions,
};
use grein_tui::theme::{SettingsModalTab, ThemePalette, ThemePreset};
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::style::{Color, Modifier};
use ratatui::Terminal;

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn render_buffer(app: &mut App, w: u16, h: u16) -> Buffer {
    let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
    draw_frame_mut(&mut terminal, app).unwrap();
    terminal.backend().buffer().clone()
}

fn buffer_to_string(buf: &Buffer) -> String {
    let mut out = String::new();
    for y in 0..buf.area.height {
        for x in 0..buf.area.width {
            out.push_str(buf[(x, y)].symbol());
        }
        out.push('\n');
    }
    out
}

struct MockClipboard;

impl ClipboardPort for MockClipboard {
    fn copy(&self, _text: &str) -> Result<String, String> {
        Ok("mock".to_string())
    }

    fn read_clipboard(&self) -> Result<String, String> {
        Ok(String::new())
    }

    fn read_primary(&self) -> Result<String, String> {
        Ok(String::new())
    }
}

type SentNotifications = Arc<Mutex<Vec<(String, String)>>>;

struct SpyTerminalAdapter {
    notifications: SentNotifications,
}

impl SpyTerminalAdapter {
    fn new() -> (Self, SentNotifications) {
        let notifications = Arc::new(Mutex::new(Vec::new()));
        (
            Self {
                notifications: Arc::clone(&notifications),
            },
            notifications,
        )
    }
}

impl TerminalAdapter for SpyTerminalAdapter {
    fn kind(&self) -> TerminalKind {
        TerminalKind::Ghostty
    }

    fn display_name(&self) -> &'static str {
        "SpyGhostty"
    }

    fn matches(&self, _env: &TerminalEnv) -> Option<u8> {
        Some(100)
    }

    fn capabilities(&self, _env: &TerminalEnv) -> TerminalCapabilities {
        TerminalCapabilities {
            color: ColorCapability::TrueColor,
            keyboard_protocol: KeyboardProtocolPolicy::KittyDisambiguate,
            osc52_clipboard: true,
            osc8_hyperlinks: true,
            focus_events: true,
            bracketed_paste: true,
            notes: Vec::new(),
        }
    }

    fn protocol_plan(
        &self,
        _env: &TerminalEnv,
        _opts: &TerminalSessionOptions,
    ) -> TerminalProtocolPlan {
        TerminalProtocolPlan::default()
    }

    fn encode_osc52(&self, payload_b64: &str) -> String {
        format!("\x1b]52;c;{payload_b64}\x07")
    }

    fn encode_notification(&self, title: &str, body: &str) -> Option<String> {
        self.notifications
            .lock()
            .unwrap()
            .push((title.to_string(), body.to_string()));
        Some(format!(
            "\x1b]9;{}: {}\x07",
            sanitize_notification_text(title),
            sanitize_notification_text(body)
        ))
    }

    fn diagnostic_hints(&self, _env: &TerminalEnv) -> Vec<TerminalHint> {
        Vec::new()
    }
}

fn setup_two_thread_app() -> App {
    let mut app = App::new();
    app.services.clipboard = Arc::new(MockClipboard);
    apply_hydrated_session(
        &mut app,
        &HydratedSession {
            active_thread_id: "t-active".to_string(),
            threads: vec![
                HydratedThread {
                    id: "t-active".to_string(),
                    title: "ActiveThread".to_string(),
                    custom_name: None,
                    turns: Vec::new(),
                    agent_provider: None,
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "t-bg".to_string(),
                    title: "BgWorker".to_string(),
                    custom_name: None,
                    turns: Vec::new(),
                    agent_provider: None,
                    ..HydratedThread::default()
                },
            ],
        },
    );
    app
}

#[test]
fn unread_badges_set_prioritize_render_and_clear_across_lifecycle() {
    let mut app = setup_two_thread_app();

    // Active thread completion does NOT mark unread badge
    apply_engine_event(
        &mut app,
        TuiEngineEvent::TurnCompleted {
            thread_id: "t-active".to_string(),
            billed_tokens: None,
        },
    );
    assert_eq!(app.effective_unread_badge("t-active"), None);

    // Background thread completion marks Completed ('✓' in theme.success)
    apply_engine_event(
        &mut app,
        TuiEngineEvent::TurnCompleted {
            thread_id: "t-bg".to_string(),
            billed_tokens: None,
        },
    );
    assert_eq!(
        app.effective_unread_badge("t-bg"),
        Some(UnreadBadge::Completed)
    );

    let buf_completed = render_buffer(&mut app, 120, 20);
    let screen_completed = buffer_to_string(&buf_completed);
    assert!(
        screen_completed.contains("BgWorker ✓"),
        "expected '✓' badge on BgWorker row:\n{screen_completed}"
    );
    // Verify '✓' color is theme.success
    let check_cell = (0..buf_completed.area.height)
        .flat_map(|y| (0..buf_completed.area.width).map(move |x| (x, y)))
        .find(|&(x, y)| {
            buf_completed[(x, y)].symbol() == "✓"
                && (x..x + 1).all(|_| {
                    let row_str: String = (0..buf_completed.area.width)
                        .map(|cx| buf_completed[(cx, y)].symbol())
                        .collect();
                    row_str.contains("BgWorker")
                })
        })
        .expect("should find ✓ cell on BgWorker row");
    assert_eq!(
        buf_completed[check_cell].fg,
        app.ui_prefs.theme_palette.success
    );

    // Background PermissionRequested escalates to Attention ('!' in theme.error + BOLD)
    apply_engine_event(
        &mut app,
        TuiEngineEvent::PermissionRequested {
            request_id: "perm-bg-1".to_string(),
            description: "Run cargo test".to_string(),
            thread_id: Some("t-bg".to_string()),
            tool_name: Some("bash".to_string()),
            options: vec![PermissionOption {
                option_id: "allow".to_string(),
                name: "Allow".to_string(),
                kind: "allow_once".to_string(),
            }],
        },
    );
    assert_eq!(
        app.effective_unread_badge("t-bg"),
        Some(UnreadBadge::Attention)
    );

    // Subsequent TurnCompleted must NOT downgrade Attention -> Completed
    apply_engine_event(
        &mut app,
        TuiEngineEvent::TurnCompleted {
            thread_id: "t-bg".to_string(),
            billed_tokens: None,
        },
    );
    assert_eq!(
        app.effective_unread_badge("t-bg"),
        Some(UnreadBadge::Attention)
    );

    let buf_attention = render_buffer(&mut app, 120, 20);
    let screen_attention = buffer_to_string(&buf_attention);
    assert!(
        screen_attention.contains("BgWorker !"),
        "expected '!' badge on BgWorker row:\n{screen_attention}"
    );
    let bang_cell = (0..buf_attention.area.height)
        .flat_map(|y| (0..buf_attention.area.width).map(move |x| (x, y)))
        .find(|&(x, y)| {
            buf_attention[(x, y)].symbol() == "!" && {
                let row_str: String = (0..buf_attention.area.width)
                    .map(|cx| buf_attention[(cx, y)].symbol())
                    .collect();
                row_str.contains("BgWorker")
            }
        })
        .expect("should find ! cell on BgWorker row");
    assert_eq!(
        buf_attention[bang_cell].fg,
        app.ui_prefs.theme_palette.error
    );
    assert!(buf_attention[bang_cell].modifier.contains(Modifier::BOLD));

    // Background permission does not steal modal; reviewing via :permissions and resolving clears unread badge for t-bg
    assert!(app.active_permission().is_none());
    app.open_deferred_permissions();
    assert_eq!(
        app.active_permission().map(|p| p.request_id.as_str()),
        Some("perm-bg-1")
    );
    app.resolve_active_permission(true);
    assert_eq!(app.effective_unread_badge("t-bg"), None);

    // Pending permission queued in deferred_permissions also triggers Attention even if unread_badges is empty
    app.push_permission(PendingPermission {
        request_id: "perm-active".to_string(),
        description: "First".to_string(),
        thread_id: Some("t-active".to_string()),
        tool_name: None,
        options: Vec::new(),
        selected_idx: 0,
    });
    app.push_permission(PendingPermission {
        request_id: "perm-bg-queued".to_string(),
        description: "Queued".to_string(),
        thread_id: Some("t-bg".to_string()),
        tool_name: None,
        options: Vec::new(),
        selected_idx: 0,
    });
    assert_eq!(
        app.effective_unread_badge("t-bg"),
        Some(UnreadBadge::Attention)
    );
    app.resolve_active_permission(true);
    app.open_deferred_permissions();
    app.resolve_active_permission(true);
    assert_eq!(app.effective_unread_badge("t-bg"), None);

    // ThreadStatusChanged "error" on background thread sets Attention, cleared on switch_thread
    apply_engine_event(
        &mut app,
        TuiEngineEvent::ThreadStatusChanged {
            thread_id: "t-bg".to_string(),
            status: "error".to_string(),
        },
    );
    assert_eq!(
        app.effective_unread_badge("t-bg"),
        Some(UnreadBadge::Attention)
    );
    app.switch_thread("t-bg");
    assert_eq!(app.effective_unread_badge("t-bg"), None);

    // Event::FocusGained clears active_thread_id's badge if present
    app.dopamine
        .unread_badges
        .insert("t-bg".to_string(), UnreadBadge::Completed);
    app.interaction.terminal_focused = false;
    handle_event(&mut app, Event::FocusGained).unwrap();
    assert!(app.interaction.terminal_focused);
    assert_eq!(app.effective_unread_badge("t-bg"), None);

    // ThreadDeleted fallback clears target's unread badge
    app.dopamine
        .unread_badges
        .insert("t-active".to_string(), UnreadBadge::Completed);
    apply_engine_event(
        &mut app,
        TuiEngineEvent::ThreadDeleted {
            thread_id: "t-bg".to_string(),
            next_active_thread_id: "t-active".to_string(),
        },
    );
    assert_eq!(app.thread_store.active_thread_id, "t-active");
    assert_eq!(app.effective_unread_badge("t-active"), None);
}

#[test]
fn copy_flash_triggers_on_mouse_and_colon_copy_and_expires_after_150ms() {
    let mut app = setup_two_thread_app();
    app.thread_store.active_transcript_md = "Hello world from assistant\n".to_string();
    app.thread_store.thread_transcripts.insert(
        "t-active".to_string(),
        app.thread_store.active_transcript_md.clone(),
    );
    app.thread_store.threads.push(ThreadItem {
        id: "t-term".to_string(),
        title: "Terminal".to_string(),
        custom_name: None,
        anchors: Vec::new(),
    });
    app.thread_store.thread_meta.insert(
        "t-term".to_string(),
        ThreadMeta {
            thread_id: "t-term".to_string(),
            kind: grein_core::ThreadKind::Terminal,
            ..ThreadMeta::default()
        },
    );
    app.thread_store.pty_screens.insert(
        "t-term".to_string(),
        PtyScreenSnapshot {
            rows: 4,
            cols: 20,
            cells: vec![vec![
                PtyCell {
                    contents: "O".to_string(),
                    ..PtyCell::default()
                },
                PtyCell {
                    contents: "K".to_string(),
                    ..PtyCell::default()
                },
            ]],
            ..PtyScreenSnapshot::default()
        },
    );

    // Initial render populates pane_rects & last_rendered_lines
    let _ = render_buffer(&mut app, 100, 24);
    let right_inner = app
        .interaction
        .pane_rects
        .right_inner
        .expect("right_inner rect");

    // 1) Mouse drag marks selection without flash, then explicit Ctrl+C copies, clears selection, and triggers border_only flash
    let drag_y = right_inner.y;
    let start_x = right_inner.x;
    let end_x = right_inner.x + 4;
    app.handle_mouse_event(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: start_x,
        row: drag_y,
        modifiers: KeyModifiers::NONE,
    });
    app.handle_mouse_event(MouseEvent {
        kind: MouseEventKind::Drag(MouseButton::Left),
        column: end_x,
        row: drag_y,
        modifiers: KeyModifiers::NONE,
    });
    app.handle_mouse_event(MouseEvent {
        kind: MouseEventKind::Up(MouseButton::Left),
        column: end_x,
        row: drag_y,
        modifiers: KeyModifiers::NONE,
    });
    assert!(app.dopamine.copy_flash.is_none());

    let sel_buf = render_buffer(&mut app, 100, 24);
    assert_eq!(
        sel_buf[(start_x, drag_y)].bg,
        app.ui_prefs.theme_palette.selection_bg
    );
    assert_eq!(
        sel_buf[(start_x, drag_y)].fg,
        app.ui_prefs.theme_palette.selection_fg
    );

    assert!(app.handle_key_event(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL,)));
    assert!(app.interaction.pane_selection.is_none());

    let flash = app
        .dopamine
        .copy_flash
        .clone()
        .expect("explicit selection copy should trigger copy_flash");
    assert_eq!(flash.pane, FocusedPane::Transcript);
    assert!(flash.border_only);

    let border_x = right_inner.x.saturating_sub(1);
    let border_y = right_inner.y;
    let flash_buf = render_buffer(&mut app, 100, 24);
    assert_eq!(
        flash_buf[(border_x, border_y)].fg,
        app.ui_prefs.theme_palette.success
    );

    // Expiry before deadline is a no-op; expiry after 150ms reverts border flash
    let before = flash.expires_at - Duration::from_millis(10);
    assert!(!app.expire_copy_flash_if_needed(before));
    assert!(app.dopamine.copy_flash.is_some());

    let after = flash.expires_at + Duration::from_millis(1);
    assert!(app.expire_copy_flash_if_needed(after));
    assert!(app.dopamine.copy_flash.is_none());

    let reverted_buf = render_buffer(&mut app, 100, 24);
    assert_ne!(
        reverted_buf[(border_x, border_y)].fg,
        app.ui_prefs.theme_palette.success
    );

    // clear_pane_selection clears any active flash
    app.trigger_copy_flash(FocusedPane::Transcript, false);
    app.clear_pane_selection();
    assert!(app.dopamine.copy_flash.is_none());

    // 2) Keyboard /:copy -> border_only = true, right-pane border painted in theme.success
    app.thread_store.active_transcript_md = "## Assistant\nCopyable reply text\n".to_string();
    app.submit_composer_prompt("/:copy");
    let kb_flash = app
        .dopamine
        .copy_flash
        .as_ref()
        .expect("/:copy should trigger copy_flash");
    assert_eq!(kb_flash.pane, FocusedPane::Transcript);
    assert!(kb_flash.border_only);

    let border_buf = render_buffer(&mut app, 100, 24);
    let border_x = right_inner.x.saturating_sub(1);
    let border_y = right_inner.y;
    assert_eq!(
        border_buf[(border_x, border_y)].fg,
        app.ui_prefs.theme_palette.success
    );

    // switch_thread clears flash
    app.switch_thread("t-term");
    assert!(app.dopamine.copy_flash.is_none());

    // Expire check with real Instant sleep (>150ms)
    app.trigger_copy_flash(FocusedPane::Terminal, true);
    let term_buf = render_buffer(&mut app, 100, 24);
    assert_eq!(
        term_buf[(border_x, border_y)].fg,
        app.ui_prefs.theme_palette.success
    );
    std::thread::sleep(Duration::from_millis(160));
    assert!(app.expire_copy_flash_if_needed(Instant::now()));
    assert!(app.dopamine.copy_flash.is_none());
}

#[test]
fn copy_flash_interior_maintains_high_contrast_across_dark_light_and_ansi_themes() {
    for preset in [
        ThemePreset::TokyoNight,
        ThemePreset::CatppuccinLatte,
        ThemePreset::Ansi,
    ] {
        let mut app = setup_two_thread_app();
        app.ui_prefs.theme_preset = preset;
        app.ui_prefs.theme_palette = ThemePalette::from_preset(preset);
        app.thread_store.active_transcript_md = "Hello contrast world\n".to_string();
        app.thread_store.thread_transcripts.insert(
            "t-active".to_string(),
            app.thread_store.active_transcript_md.clone(),
        );

        let _ = render_buffer(&mut app, 100, 24);
        let right_inner = app
            .interaction
            .pane_rects
            .right_inner
            .expect("right_inner rect");
        let y = right_inner.y;
        app.handle_mouse_event(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: right_inner.x,
            row: y,
            modifiers: KeyModifiers::NONE,
        });
        app.handle_mouse_event(MouseEvent {
            kind: MouseEventKind::Drag(MouseButton::Left),
            column: right_inner.x + 5,
            row: y,
            modifiers: KeyModifiers::NONE,
        });
        app.handle_mouse_event(MouseEvent {
            kind: MouseEventKind::Up(MouseButton::Left),
            column: right_inner.x + 5,
            row: y,
            modifiers: KeyModifiers::NONE,
        });

        app.trigger_copy_flash(FocusedPane::Transcript, false);
        let buf = render_buffer(&mut app, 100, 24);
        let cell = &buf[(right_inner.x + 2, y)];
        assert_eq!(
            cell.bg, app.ui_prefs.theme_palette.success,
            "interior flash bg mismatch for {preset:?}"
        );
        assert_ne!(
            cell.fg,
            Color::Reset,
            "interior flash fg must never be Color::Reset for {preset:?}"
        );
        assert_ne!(
            cell.fg, cell.bg,
            "interior flash fg must differ from bg for {preset:?}"
        );
    }
}

#[test]
fn osc_notification_encoding_sanitization_settings_and_focus_gating() {
    // 1) Provider encoding formats
    let kitty = KittyProvider;
    assert_eq!(
        kitty.encode_notification("Grein", "Build done").as_deref(),
        Some("\x1b]99;i=grein:d=0:p=title;Grein\x1b\\\x1b]99;i=grein:d=1:p=body;Build done\x1b\\")
    );

    for provider in [
        &GhosttyProvider as &dyn TerminalAdapter,
        &ITerm2Provider,
        &WezTermProvider,
    ] {
        assert_eq!(
            provider
                .encode_notification("Grein", "Build done")
                .as_deref(),
            Some("\x1b]9;Grein: Build done\x07")
        );
    }

    assert_eq!(
        TmuxProvider
            .encode_notification("Grein", "Build done")
            .as_deref(),
        Some("\x1bPtmux;\x1b\x1b]9;Grein: Build done\x07\x1b\\")
    );

    for provider in [
        &AppleTerminalProvider as &dyn TerminalAdapter,
        &AlacrittyProvider,
        &ZellijProvider,
        &GenericXtermProvider,
    ] {
        assert_eq!(provider.encode_notification("Grein", "Build done"), None);
    }

    // 2) Control-char and semicolon sanitization
    let dirty = "Task;\x1b]9;pwn\x07\r\n\0\u{009d}ok";
    let sanitized = sanitize_notification_text(dirty);
    assert!(!sanitized.contains('\x1b'));
    assert!(!sanitized.contains('\x07'));
    assert!(!sanitized.contains('\r'));
    assert!(!sanitized.contains('\n'));
    assert!(!sanitized.contains('\0'));
    assert!(!sanitized.contains('\u{009d}'));
    assert!(!sanitized.contains(';'));
    assert_eq!(sanitized, "Task]9pwnok");

    let kitty_sanitized = KittyProvider
        .encode_notification("T;\x1b[31m", "B\x07\n;")
        .unwrap();
    assert_eq!(
        kitty_sanitized,
        "\x1b]99;i=grein:d=0:p=title;T[31m\x1b\\\x1b]99;i=grein:d=1:p=body;B\x1b\\"
    );

    // 3) Settings toggle + preference persistence
    let (spy, sent) = SpyTerminalAdapter::new();
    let mut app = setup_two_thread_app();
    app.services.terminal = Arc::new(spy);
    assert!(!app.dopamine.desktop_notifications);

    app.open_theme_picker_on_tab(SettingsModalTab::Settings);
    for _ in 0..8 {
        app.handle_key_event(key(KeyCode::Down));
    }
    app.handle_key_event(key(KeyCode::Char(' ')));
    assert!(app.dopamine.desktop_notifications);
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::SaveUiPreference {
            key: "desktop_notifications".to_string(),
            value: "true".to_string(),
        })
    );

    // apply_preferences restores desktop_notifications
    let mut ui = BTreeMap::new();
    ui.insert("desktop_notifications".to_string(), "false".to_string());
    app.apply_preferences(&UserPreferencesSnapshot {
        ui,
        ..UserPreferencesSnapshot::default()
    });
    assert!(!app.dopamine.desktop_notifications);

    // 4) Dispatch gating: desktop_notifications && !terminal_focused && (elapsed >= 10s or permission)
    app.interaction.terminal_focused = false;
    app.thread_store
        .thread_turn_started_ms
        .insert("t-bg".to_string(), now_epoch_ms().saturating_sub(15_000));
    apply_engine_event(
        &mut app,
        TuiEngineEvent::TurnCompleted {
            thread_id: "t-bg".to_string(),
            billed_tokens: None,
        },
    );
    assert!(
        sent.lock().unwrap().is_empty(),
        "disabled setting must not notify"
    );

    // Enable setting, but terminal is focused -> no notification
    app.dopamine.desktop_notifications = true;
    app.interaction.terminal_focused = true;
    app.thread_store
        .thread_turn_started_ms
        .insert("t-bg".to_string(), now_epoch_ms().saturating_sub(15_000));
    apply_engine_event(
        &mut app,
        TuiEngineEvent::TurnCompleted {
            thread_id: "t-bg".to_string(),
            billed_tokens: None,
        },
    );
    assert!(
        sent.lock().unwrap().is_empty(),
        "focused terminal must not notify"
    );

    // Unfocused, but elapsed < 10s (5s) -> no notification
    app.interaction.terminal_focused = false;
    app.thread_store
        .thread_turn_started_ms
        .insert("t-bg".to_string(), now_epoch_ms().saturating_sub(5_000));
    apply_engine_event(
        &mut app,
        TuiEngineEvent::TurnCompleted {
            thread_id: "t-bg".to_string(),
            billed_tokens: None,
        },
    );
    assert!(sent.lock().unwrap().is_empty(), "<10s turn must not notify");

    // Unfocused and elapsed >= 10s -> notifies!
    app.thread_store
        .thread_turn_started_ms
        .insert("t-bg".to_string(), now_epoch_ms().saturating_sub(12_000));
    apply_engine_event(
        &mut app,
        TuiEngineEvent::TurnCompleted {
            thread_id: "t-bg".to_string(),
            billed_tokens: None,
        },
    );
    assert_eq!(sent.lock().unwrap().len(), 1);
    assert!(sent.lock().unwrap()[0].1.contains("BgWorker"));

    // Unfocused PermissionRequested -> notifies!
    apply_engine_event(
        &mut app,
        TuiEngineEvent::PermissionRequested {
            request_id: "req-notify".to_string(),
            description: "Allow write".to_string(),
            thread_id: Some("t-bg".to_string()),
            tool_name: Some("write_file".to_string()),
            options: Vec::new(),
        },
    );
    assert_eq!(sent.lock().unwrap().len(), 2);
    assert_eq!(sent.lock().unwrap()[1].0, "Grein · Permission");
}
