use std::io;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
use grein_core::profiles::BadgeTone;
use grein_core::ThreadKind;
use grein_tui::app::{App, AppAction, FocusedPane};
use grein_tui::engine_port::{
    HydratedSession, HydratedThread, ProfileSummary, ThreadMeta, TuiEngineEvent, TuiEnginePort,
    UserPreferencesSnapshot,
};
use grein_tui::render::render_app_mut;
use grein_tui::runner::{apply_engine_event, apply_hydrated_session, run_with_engine_events};
use grein_tui::theme::SettingsModalTab;
use ratatui::backend::TestBackend;
use ratatui::Terminal;
use tokio::sync::mpsc;
use tokio::time::timeout;

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn ctrl(ch: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(ch), KeyModifiers::CONTROL)
}

fn shift(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::SHIFT)
}

fn shift_char(ch: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(ch), KeyModifiers::SHIFT)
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

fn sample_profiles() -> Vec<ProfileSummary> {
    vec![
        ProfileSummary {
            name: "default".to_string(),
            badge: None,
            badge_tone: BadgeTone::Info,
            prompt_on_enter: false,
            backend: "host".to_string(),
            mcp_count: 0,
            is_default: true,
            description: Some("Host default environment".to_string()),
        },
        ProfileSummary {
            name: "prod-ro".to_string(),
            badge: Some("PROD-RO".to_string()),
            badge_tone: BadgeTone::Warning,
            prompt_on_enter: false,
            backend: "podman".to_string(),
            mcp_count: 1,
            is_default: false,
            description: Some("Read-only production workspace".to_string()),
        },
        ProfileSummary {
            name: "prod-rw".to_string(),
            badge: Some("PROD-RW".to_string()),
            badge_tone: BadgeTone::Error,
            prompt_on_enter: true,
            backend: "podman".to_string(),
            mcp_count: 2,
            is_default: false,
            description: Some("Guarded read-write production workspace".to_string()),
        },
    ]
}

fn make_profile_root_meta(
    id: &str,
    name: &str,
    profile: Option<&str>,
    badge: Option<&str>,
    tone: Option<&str>,
    prompt_on_enter: bool,
) -> ThreadMeta {
    ThreadMeta {
        thread_id: id.to_string(),
        parent_thread_id: None,
        kind: ThreadKind::Group,
        custom_name: Some(name.to_string()),
        profile_id: profile.map(str::to_string),
        profile_badge: badge.map(str::to_string),
        profile_badge_tone: tone.map(str::to_string),
        profile_prompt_on_enter: prompt_on_enter,
        ..ThreadMeta::default()
    }
}

fn make_child_meta(id: &str, parent: &str, kind: ThreadKind) -> ThreadMeta {
    ThreadMeta {
        thread_id: id.to_string(),
        parent_thread_id: Some(parent.to_string()),
        kind,
        cwd: Some("/tmp/repo".to_string()),
        ..ThreadMeta::default()
    }
}

fn build_multi_profile_app() -> App {
    let mut app = App::new();
    app.set_profiles(sample_profiles());
    apply_hydrated_session(
        &mut app,
        &HydratedSession {
            active_thread_id: "a1".to_string(),
            threads: vec![
                HydratedThread {
                    id: "root-1".to_string(),
                    title: "eldi-be".to_string(),
                    custom_name: Some("eldi-be".to_string()),
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "a1".to_string(),
                    title: "Agent 1".to_string(),
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "t1".to_string(),
                    title: "Shell 1".to_string(),
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "root-2".to_string(),
                    title: "prod-app".to_string(),
                    custom_name: Some("prod-app".to_string()),
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "a2".to_string(),
                    title: "Agent 2".to_string(),
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "t2".to_string(),
                    title: "Shell 2".to_string(),
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "root-3".to_string(),
                    title: "prod-db".to_string(),
                    custom_name: Some("prod-db".to_string()),
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "a3".to_string(),
                    title: "Agent 3".to_string(),
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "root-4".to_string(),
                    title: "ro-audit".to_string(),
                    custom_name: Some("ro-audit".to_string()),
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "a4".to_string(),
                    title: "Agent 4".to_string(),
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "root-5".to_string(),
                    title: "empty-ro".to_string(),
                    custom_name: Some("empty-ro".to_string()),
                    ..HydratedThread::default()
                },
            ],
        },
    );
    apply_engine_event(
        &mut app,
        TuiEngineEvent::ThreadMetadataUpdated {
            meta: vec![
                make_profile_root_meta("root-1", "eldi-be", Some("default"), None, None, false),
                make_child_meta("a1", "root-1", ThreadKind::Agent),
                make_child_meta("t1", "root-1", ThreadKind::Terminal),
                make_profile_root_meta(
                    "root-2",
                    "prod-app",
                    Some("prod-rw"),
                    Some("PROD-RW"),
                    Some("error"),
                    true,
                ),
                make_child_meta("a2", "root-2", ThreadKind::Agent),
                make_child_meta("t2", "root-2", ThreadKind::Terminal),
                make_profile_root_meta(
                    "root-3",
                    "prod-db",
                    Some("prod-rw"),
                    Some("PROD-RW"),
                    Some("error"),
                    true,
                ),
                make_child_meta("a3", "root-3", ThreadKind::Agent),
                make_profile_root_meta(
                    "root-4",
                    "ro-audit",
                    Some("prod-ro"),
                    Some("PROD-RO"),
                    Some("warning"),
                    false,
                ),
                make_child_meta("a4", "root-4", ThreadKind::Agent),
                make_profile_root_meta(
                    "root-5",
                    "empty-ro",
                    Some("prod-ro"),
                    Some("PROD-RO"),
                    Some("warning"),
                    false,
                ),
            ],
        },
    );
    app
}

#[test]
fn test_option_b_profile_root_resolution_and_last_visited_child_memory() {
    let mut app = build_multi_profile_app();
    assert_eq!(app.active_thread_id(), "a1");
    assert_eq!(app.focused_pane(), FocusedPane::Composer);

    // Unguarded jump to root-4 (prod-ro) via Ctrl+G 4 opens a4 directly in WRITE Composer
    assert!(app.handle_key_event(ctrl('g')));
    assert!(app.handle_key_event(key(KeyCode::Char('4'))));
    assert!(app.modals.profile_enter().is_none());
    assert_eq!(app.active_thread_id(), "a4");
    assert_eq!(app.focused_pane(), FocusedPane::Composer);

    // Empty Profile Root root-5 via Ctrl+G 5 focuses Overview pane (FocusedPane::Tree)
    assert!(app.handle_key_event(ctrl('g')));
    assert!(app.handle_key_event(key(KeyCode::Char('5'))));
    assert_eq!(app.active_thread_id(), "root-5");
    assert_eq!(app.focused_pane(), FocusedPane::Tree);

    // Overview pane renders profile badge, backend, mcp count, and guard status
    let mut terminal = Terminal::new(TestBackend::new(120, 26)).unwrap();
    terminal.draw(|f| render_app_mut(f, &mut app)).unwrap();
    let overview = render_screen(&terminal);
    assert!(overview.contains("Group Overview"), "{overview}");
    assert!(overview.contains("Profile:"), "{overview}");
    assert!(overview.contains("[PROD-RO]"), "{overview}");
    assert!(overview.contains("podman"), "{overview}");
    assert!(overview.contains("1 mcp"), "{overview}");
    assert!(overview.contains("direct"), "{overview}");

    // Jump to guarded root-2 via Ctrl+G 2, confirm, then switch to t2 (Terminal), jump away, and jump back -> restores t2
    assert!(app.handle_key_event(ctrl('g')));
    assert!(app.handle_key_event(key(KeyCode::Char('2'))));
    assert!(app.modals.profile_enter().is_some());
    assert!(app.handle_key_event(key(KeyCode::Char('y'))));
    assert_eq!(app.active_thread_id(), "a2");
    assert_eq!(app.focused_pane(), FocusedPane::Composer);

    // Switch to child t2 (Terminal) inside root-2
    assert!(app.handle_key_event(shift(KeyCode::Down)));
    assert_eq!(app.active_thread_id(), "t2");
    assert_eq!(app.focused_pane(), FocusedPane::Terminal);

    // Jump to root-1 (default) via Ctrl+G 1 (unguarded)
    assert!(app.handle_key_event(ctrl('g')));
    assert!(app.handle_key_event(key(KeyCode::Char('1'))));
    assert_eq!(app.active_thread_id(), "a1");
    assert_eq!(app.focused_pane(), FocusedPane::Composer);

    // Jump back to root-2 and confirm -> resolves directly to remembered child t2 in Terminal WRITE mode!
    assert!(app.handle_key_event(ctrl('g')));
    assert!(app.handle_key_event(key(KeyCode::Char('2'))));
    assert!(app.modals.profile_enter().is_some());
    assert!(app.handle_key_event(key(KeyCode::Enter)));
    assert_eq!(app.active_thread_id(), "t2");
    assert_eq!(app.focused_pane(), FocusedPane::Terminal);
}

#[test]
fn test_prompt_on_enter_guarded_crossings_same_profile_and_manage_cursor_safety() {
    let mut app = build_multi_profile_app();
    assert_eq!(app.active_thread_id(), "a1");
    assert_eq!(app.effective_thread_profile("a1"), "default");

    // 1. Moving highlight in MANAGE with j/k/Up/Down onto guarded root-2 NEVER prompts
    app.set_focus(FocusedPane::Tree);
    let r2_idx = app
        .thread_store
        .tree
        .nodes
        .iter()
        .position(|n| matches!(n, grein_tui::ui::tree::TreeNode::Thread(t) if t.id == "root-2"))
        .unwrap();
    let start_idx = app.thread_store.tree.selected_index().unwrap_or(0);
    for _ in start_idx..r2_idx {
        assert!(app.handle_key_event(key(KeyCode::Char('j'))));
    }
    assert_eq!(app.thread_store.tree.selected_index(), Some(r2_idx));
    assert!(app.modals.profile_enter().is_none());
    assert_eq!(app.active_thread_id(), "a1");

    // 2. Pressing Enter on highlighted guarded root-2 opens PendingProfileEnterConfirm; n/Esc cancels
    assert!(app.handle_key_event(key(KeyCode::Enter)));
    let pending = app
        .modals
        .profile_enter()
        .expect("cross-profile enter into prod-rw must prompt");
    assert_eq!(pending.target_thread_id, "a2");
    assert_eq!(pending.badge, "PROD-RW");
    assert_eq!(app.active_thread_id(), "a1");

    // Render confirmation modal
    let mut terminal = Terminal::new(TestBackend::new(110, 24)).unwrap();
    terminal.draw(|f| render_app_mut(f, &mut app)).unwrap();
    let modal_screen = render_screen(&terminal);
    assert!(modal_screen.contains("Enter [PROD-RW]?"), "{modal_screen}");
    assert!(modal_screen.contains("[y] Enter"), "{modal_screen}");

    // Cancel with 'n' keeps active thread a1
    assert!(app.handle_key_event(key(KeyCode::Char('n'))));
    assert!(app.modals.profile_enter().is_none());
    assert_eq!(app.active_thread_id(), "a1");

    // Cancel with Esc on Ctrl+G 2 also keeps active thread a1
    assert!(app.handle_key_event(ctrl('g')));
    assert!(app.handle_key_event(key(KeyCode::Char('2'))));
    assert!(app.modals.profile_enter().is_some());
    assert!(app.handle_key_event(key(KeyCode::Esc)));
    assert!(app.modals.profile_enter().is_none());
    assert_eq!(app.active_thread_id(), "a1");

    // 3. Cross-profile Shift+Down from root-1 (default) -> root-2 (prod-rw) prompts; y activates a2
    let r1_idx = app
        .thread_store
        .tree
        .nodes
        .iter()
        .position(|n| matches!(n, grein_tui::ui::tree::TreeNode::Thread(t) if t.id == "root-1"))
        .unwrap();
    app.thread_store.tree.select_index(r1_idx);
    assert!(app.handle_key_event(shift(KeyCode::Down)));
    assert!(app.modals.profile_enter().is_some());
    assert_eq!(app.active_thread_id(), "a1");
    assert!(app.handle_key_event(key(KeyCode::Char('y'))));
    assert!(app.modals.profile_enter().is_none());
    assert_eq!(app.active_thread_id(), "a2");

    // 4. Same-profile switch: root-2 [prod-rw] -> root-3 [prod-rw] via MANAGE '3' AND Shift+Arrows is INSTANT (NO modal!)
    assert!(app.handle_key_event(key(KeyCode::Char('3'))));
    assert!(app.modals.profile_enter().is_none());
    assert_eq!(app.active_thread_id(), "a3");
    assert_eq!(app.focused_pane(), FocusedPane::Composer);

    // Shift+Left to root-3, Shift+Up to root-2 -> a2 (same prod-rw profile -> NO modal!)
    assert!(app.handle_key_event(shift(KeyCode::Left)));
    assert_eq!(app.active_thread_id(), "root-3");
    assert!(app.modals.profile_enter().is_none());
    assert!(app.handle_key_event(shift(KeyCode::Up)));
    assert!(app.modals.profile_enter().is_none());
    assert_eq!(app.active_thread_id(), "a2");

    // 5. Cross-profile switch into unguarded prod-ro (root-4) from prod-rw is instant (NO modal)
    assert!(app.handle_key_event(key(KeyCode::Char('4'))));
    assert!(app.modals.profile_enter().is_none());
    assert_eq!(app.active_thread_id(), "a4");
}

#[test]
fn test_zero_badge_noise_when_only_default_profile_exists() {
    let mut app = App::new();
    app.set_profiles(vec![ProfileSummary {
        name: "default".to_string(),
        badge: Some("DEFAULT".to_string()),
        badge_tone: BadgeTone::Info,
        prompt_on_enter: false,
        backend: "host".to_string(),
        mcp_count: 0,
        is_default: true,
        description: None,
    }]);
    apply_hydrated_session(
        &mut app,
        &HydratedSession {
            active_thread_id: "a1".to_string(),
            threads: vec![
                HydratedThread {
                    id: "root-1".to_string(),
                    title: "eldi-be".to_string(),
                    custom_name: Some("eldi-be".to_string()),
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "a1".to_string(),
                    title: "Agent 1".to_string(),
                    ..HydratedThread::default()
                },
            ],
        },
    );
    apply_engine_event(
        &mut app,
        TuiEngineEvent::ThreadMetadataUpdated {
            meta: vec![
                make_profile_root_meta("root-1", "eldi-be", Some("default"), None, None, false),
                make_child_meta("a1", "root-1", ThreadKind::Agent),
            ],
        },
    );

    assert!(!app.has_named_profiles());
    let mut terminal = Terminal::new(TestBackend::new(120, 24)).unwrap();
    terminal.draw(|f| render_app_mut(f, &mut app)).unwrap();
    let screen = render_screen(&terminal);
    assert!(
        screen.contains("1 ▾ [eldi-be]") || screen.contains("eldi-be"),
        "{screen}"
    );
    assert!(!screen.contains("[default]"), "{screen}");
    assert!(!screen.contains("[DEFAULT]"), "{screen}");
    assert!(!screen.contains(" DEFAULT "), "{screen}");

    // Settings modal hides Default profile row when only default exists
    app.open_theme_picker_on_tab(SettingsModalTab::Settings);
    terminal.draw(|f| render_app_mut(f, &mut app)).unwrap();
    let settings_screen = render_screen(&terminal);
    assert!(
        !settings_screen.contains("Default profile"),
        "{settings_screen}"
    );
}

#[test]
fn test_badges_status_pill_search_cursor_picker_commands_and_settings() {
    let mut app = build_multi_profile_app();
    app.ui_prefs.sandbox_mode = true;

    // Move into prod-rw (a2) via Ctrl+G 2
    assert!(app.handle_key_event(ctrl('g')));
    assert!(app.handle_key_event(key(KeyCode::Char('2'))));
    assert!(app.handle_key_event(key(KeyCode::Char('y'))));
    assert_eq!(app.active_thread_id(), "a2");

    let mut terminal = Terminal::new(TestBackend::new(140, 24)).unwrap();
    terminal.draw(|f| render_app_mut(f, &mut app)).unwrap();
    let screen = render_screen(&terminal);

    // Sidebar shows [PROD-RW] and [PROD-RO], never [default] on root-1
    assert!(screen.contains("[PROD-RW]"), "{screen}");
    assert!(screen.contains("[PROD-RO]"), "{screen}");
    assert!(!screen.contains("[default]"), "{screen}");

    // Status bar shows SANDBOX and PROD-RW pills
    let status_line = screen.lines().last().unwrap();
    assert!(status_line.contains(" SANDBOX "), "{status_line}");
    assert!(status_line.contains(" PROD-RW "), "{status_line}");

    // Search cursor alignment with BOTH SANDBOX and PROD-RW pills active
    app.set_focus(FocusedPane::Tree);
    assert!(app.handle_key_event(key(KeyCode::Char('/'))));
    for ch in "abc".chars() {
        assert!(app.handle_key_event(key(KeyCode::Char(ch))));
    }
    terminal.draw(|f| render_app_mut(f, &mut app)).unwrap();
    let cursor_pos = terminal.get_cursor_position().unwrap();
    // " MANAGE · GREIN " (16) + " " (1) + " SANDBOX " (9) + " " (1) + " PROD-RW " (9) + " " (1) + "/abc" (4) = 41
    let search_screen = render_screen(&terminal);
    let search_row = search_screen.lines().last().unwrap();
    let slash_idx = search_row.find("/abc").expect("search query on status row");
    let expected_x = search_row[..slash_idx].chars().count() as u16 + 4;
    assert_eq!(
        cursor_pos.x, expected_x,
        "cursor misaligned on:\n{search_row}"
    );
    assert!(app.handle_key_event(key(KeyCode::Esc)));

    // Retired 'P' in MANAGE is a no-op; Ctrl+G : -> profile opens ProfilePickerModal; 'd' is removed; Enter switches to existing root; 'n' creates new root
    assert!(app.handle_key_event(shift_char('P')));
    assert!(app.profile_picker().is_none());
    assert!(app.handle_key_event(key(KeyCode::Char(':'))));
    for ch in "profile".chars() {
        assert!(app.handle_key_event(key(KeyCode::Char(ch))));
    }
    assert!(app.handle_key_event(key(KeyCode::Enter)));
    assert!(app.profile_picker().is_some());
    terminal.draw(|f| render_app_mut(f, &mut app)).unwrap();
    let picker_screen = render_screen(&terminal);
    assert!(picker_screen.contains("Select Profile"), "{picker_screen}");
    assert!(picker_screen.contains("prod-rw"), "{picker_screen}");
    assert!(picker_screen.contains("· open"), "{picker_screen}");

    // 'd' no longer changes default inside ProfilePickerModal
    app.pending_actions.clear();
    assert!(app.handle_key_event(key(KeyCode::Char('d'))));
    assert_eq!(app.ui_prefs.default_profile, "default");
    assert!(app.pending_actions.is_empty());

    // Move up to prod-ro and press Enter -> switches to existing root-4 -> a4
    assert!(app.handle_key_event(key(KeyCode::Char('k'))));
    assert!(app.handle_key_event(key(KeyCode::Enter)));
    assert!(app.profile_picker().is_none());
    assert!(app.pending_actions.is_empty());
    assert_eq!(app.active_thread_id(), "a4");

    // Re-open ProfilePickerModal via ':profile' (active is prod-ro, so prod-ro is pre-selected) and press 'n' -> CreateRootWithProfile("prod-ro")
    app.set_focus(FocusedPane::Tree);
    app.execute_sidebar_command("profile");
    assert!(app.profile_picker().is_some());
    assert!(app.handle_key_event(key(KeyCode::Char('n'))));
    assert!(app.profile_picker().is_none());
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::CreateRootWithProfile {
            title: None,
            cwd: None,
            profile_id: Some("prod-ro".to_string()),
        })
    );

    // :profile default prod-rw sets default profile via command palette
    app.execute_sidebar_command("profile default prod-rw");
    assert_eq!(app.ui_prefs.default_profile, "prod-rw");
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::SetDefaultProfile("prod-rw".to_string()))
    );

    // :profile in sidebar palette and /:profile in Composer open ProfilePickerModal
    assert!(app.handle_key_event(key(KeyCode::Char(':'))));
    for ch in "profile".chars() {
        assert!(app.handle_key_event(key(KeyCode::Char(ch))));
    }
    assert!(app.handle_key_event(key(KeyCode::Enter)));
    assert!(app.profile_picker().is_some());
    assert!(app.handle_key_event(key(KeyCode::Esc)));
    assert!(app.profile_picker().is_none());

    app.set_focus(FocusedPane::Composer);
    app.submit_composer_prompt("/:profile");
    assert!(app.profile_picker().is_some());
    assert!(app.handle_key_event(key(KeyCode::Esc)));

    // /:new --profile prod-rw /tmp/repo API and /:new -p prod-ro
    app.submit_composer_prompt("/:new --profile prod-rw /tmp/repo API");
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::CreateRootWithProfile {
            title: Some("API".to_string()),
            cwd: Some("/tmp/repo".to_string()),
            profile_id: Some("prod-rw".to_string()),
        })
    );
    app.submit_composer_prompt("/:new -p prod-ro");
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::CreateRootWithProfile {
            title: None,
            cwd: None,
            profile_id: Some("prod-ro".to_string()),
        })
    );

    // Settings modal Default profile row renders and cycles when multiple profiles exist
    app.open_theme_picker_on_tab(SettingsModalTab::Settings);
    app.handle_key_event(key(KeyCode::End));
    terminal.draw(|f| render_app_mut(f, &mut app)).unwrap();
    let settings_screen = render_screen(&terminal);
    assert!(
        settings_screen.contains("Default profile"),
        "{settings_screen}"
    );
    assert!(app.handle_key_event(key(KeyCode::Char(' '))));
    assert_eq!(app.ui_prefs.default_profile, "default");
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::SetDefaultProfile("default".to_string()))
    );
}

type CreatedRootRecord = (Option<String>, Option<String>, Option<String>);

struct ProfileCapableEngine {
    events_tx: Mutex<Option<mpsc::UnboundedSender<TuiEngineEvent>>>,
    created_roots: Mutex<Vec<CreatedRootRecord>>,
    default_updates: Mutex<Vec<String>>,
}

impl ProfileCapableEngine {
    fn new() -> Self {
        Self {
            events_tx: Mutex::new(None),
            created_roots: Mutex::new(Vec::new()),
            default_updates: Mutex::new(Vec::new()),
        }
    }
}

#[async_trait::async_trait]
impl TuiEnginePort for ProfileCapableEngine {
    async fn hydrate_session(&self) -> io::Result<HydratedSession> {
        Ok(HydratedSession {
            active_thread_id: "a1".to_string(),
            threads: vec![
                HydratedThread {
                    id: "root-1".to_string(),
                    title: "eldi-be".to_string(),
                    custom_name: Some("eldi-be".to_string()),
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "a1".to_string(),
                    title: "Agent 1".to_string(),
                    ..HydratedThread::default()
                },
            ],
        })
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
        let (tx, rx) = mpsc::unbounded_channel();
        *self.events_tx.lock().unwrap() = Some(tx);
        Ok(rx)
    }
    async fn load_preferences(&self) -> io::Result<UserPreferencesSnapshot> {
        Ok(UserPreferencesSnapshot {
            default_profile: Some("default".to_string()),
            profiles: sample_profiles(),
            ..UserPreferencesSnapshot::default()
        })
    }
    async fn list_profiles(&self) -> io::Result<Vec<ProfileSummary>> {
        Ok(sample_profiles())
    }
    async fn thread_metadata(&self) -> Result<Vec<ThreadMeta>, String> {
        Ok(vec![
            make_profile_root_meta("root-1", "eldi-be", Some("default"), None, None, false),
            make_child_meta("a1", "root-1", ThreadKind::Agent),
        ])
    }
    async fn create_root_with_profile(
        &self,
        title: Option<&str>,
        cwd: Option<&str>,
        profile_id: Option<&str>,
    ) -> io::Result<HydratedThread> {
        self.created_roots.lock().unwrap().push((
            title.map(str::to_string),
            cwd.map(str::to_string),
            profile_id.map(str::to_string),
        ));
        Ok(HydratedThread {
            id: "a-new".to_string(),
            title: title.unwrap_or("New Root").to_string(),
            ..HydratedThread::default()
        })
    }
    async fn set_default_profile(&self, profile_id: &str) -> io::Result<()> {
        self.default_updates
            .lock()
            .unwrap()
            .push(profile_id.to_string());
        Ok(())
    }
}

#[tokio::test]
async fn test_runner_profile_picker_and_new_profile_root_roundtrip() {
    let engine = Arc::new(ProfileCapableEngine::new());
    let engine_dyn: Arc<dyn TuiEnginePort> = engine.clone();
    let mut terminal = Terminal::new(TestBackend::new(110, 26)).unwrap();
    let (key_tx, key_rx) = mpsc::unbounded_channel();

    let handle = tokio::spawn(async move {
        run_with_engine_events(&mut terminal, App::new(), engine_dyn, key_rx).await?;
        Ok::<_, io::Error>(terminal)
    });

    tokio::time::sleep(Duration::from_millis(60)).await;
    for ch in "/:new --profile prod-rw /tmp/prod".chars() {
        let _ = key_tx.send(Event::Key(key(KeyCode::Char(ch))));
    }
    let _ = key_tx.send(Event::Key(key(KeyCode::Enter)));
    tokio::time::sleep(Duration::from_millis(80)).await;

    // Open ProfilePicker via Ctrl+G then : -> profile; active root "a-new" preserves prod-rw (idx 2), so Up selects prod-ro (idx 1)
    let _ = key_tx.send(Event::Key(ctrl('g')));
    let _ = key_tx.send(Event::Key(key(KeyCode::Char(':'))));
    for ch in "profile".chars() {
        let _ = key_tx.send(Event::Key(key(KeyCode::Char(ch))));
    }
    let _ = key_tx.send(Event::Key(key(KeyCode::Enter)));
    let _ = key_tx.send(Event::Key(key(KeyCode::Up)));
    let _ = key_tx.send(Event::Key(key(KeyCode::Char('n'))));
    // Set default profile via command palette :profile default prod-ro
    let _ = key_tx.send(Event::Key(key(KeyCode::Char(':'))));
    for ch in "profile default prod-ro".chars() {
        let _ = key_tx.send(Event::Key(key(KeyCode::Char(ch))));
    }
    let _ = key_tx.send(Event::Key(key(KeyCode::Enter)));
    tokio::time::sleep(Duration::from_millis(80)).await;

    drop(key_tx);
    let _terminal = timeout(Duration::from_secs(3), handle)
        .await
        .expect("runner exit")
        .unwrap()
        .unwrap();

    assert_eq!(
        engine.created_roots.lock().unwrap().as_slice(),
        &[
            (
                None,
                Some("/tmp/prod".to_string()),
                Some("prod-rw".to_string())
            ),
            (None, None, Some("prod-ro".to_string()))
        ]
    );
    assert_eq!(
        engine.default_updates.lock().unwrap().as_slice(),
        &["prod-ro".to_string()]
    );
}
