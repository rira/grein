use std::collections::BTreeMap;
use std::io;
use std::sync::{Arc, Mutex};

use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
use grein_core::port::outbound::PreferenceRepository;
use grein_core::{ChromeVisibilityPrefs, ContextUsage, ThreadKind, UserPrefsStore};
use grein_tui::app::{App, AppAction, FocusedPane};
use grein_tui::engine_port::{
    AgentSlashCommand, HydratedSession, HydratedThread, PtyScreenSnapshot, SubagentSnapshot,
    SubagentStatus, ThreadMeta, TuiEngineEvent, TuiEnginePort,
};
use grein_tui::keymap::{resolve_provider, BindableAction, KeymapPreset};
use grein_tui::runner::{
    apply_engine_event, apply_hydrated_session, draw_frame_mut, run_with_engine_events_and_services,
};
use grein_tui::theme::SettingsModalTab;
use grein_tui::TuiServices;
use ratatui::backend::TestBackend;
use ratatui::Terminal;
use tokio::sync::mpsc;

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn ctrl(ch: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(ch), KeyModifiers::CONTROL)
}

fn render_screen(app: &mut App, width: u16, height: u16) -> String {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    draw_frame_mut(&mut terminal, app).unwrap();
    buffer_to_string(&terminal)
}

fn buffer_to_string(terminal: &Terminal<TestBackend>) -> String {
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

fn seed_agent_and_term_app() -> App {
    let mut app = App::new();
    apply_hydrated_session(
        &mut app,
        &HydratedSession {
            active_thread_id: "t-agent".to_string(),
            threads: vec![
                HydratedThread {
                    id: "t-agent".to_string(),
                    title: "Main".to_string(),
                    custom_name: None,
                    agent_provider: Some("agy".to_string()),
                    turns: Vec::new(),
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "t-term".to_string(),
                    title: "Terminal".to_string(),
                    custom_name: None,
                    agent_provider: None,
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
                    thread_id: "t-agent".to_string(),
                    parent_thread_id: None,
                    inherited_turn_count: 0,
                    merged: false,
                    kind: ThreadKind::Agent,
                    cwd: Some("/home/alice/projects/grein".to_string()),
                    git_branch: Some("feat/v08".to_string()),
                    git_remote: Some("org/grein".to_string()),
                    git_dirty: 0,
                    custom_name: None,
                    agent_provider: Some("agy".to_string()),
                    workspace_root: None,
                    ..ThreadMeta::default()
                },
                ThreadMeta {
                    thread_id: "t-term".to_string(),
                    parent_thread_id: None,
                    inherited_turn_count: 0,
                    merged: false,
                    kind: ThreadKind::Terminal,
                    cwd: Some("/home/alice/projects/grein".to_string()),
                    git_branch: Some("feat/v08".to_string()),
                    git_remote: None,
                    git_dirty: 0,
                    custom_name: None,
                    agent_provider: None,
                    workspace_root: None,
                    ..ThreadMeta::default()
                },
            ],
        },
    );
    app
}

#[test]
fn compact_default_footer_hints_and_detailed_toggle() {
    let mut app = seed_agent_and_term_app();
    assert!(app.ui_prefs.chrome_visibility.compact_hints);

    let idle_compact = render_screen(&mut app, 130, 24);
    let last_line = idle_compact.lines().last().unwrap();
    assert!(last_line.contains("Ctrl+G manage · /:help"), "{last_line}");
    assert!(!last_line.contains("Alt+Z sidebar"), "{last_line}");

    // Custom manage key propagates into compact hint
    app.ui_prefs
        .keymap
        .bind(BindableAction::EnterManageMode, "f6")
        .unwrap();
    let custom_compact = render_screen(&mut app, 130, 24);
    assert!(
        custom_compact
            .lines()
            .last()
            .unwrap()
            .contains("F6 manage · /:help"),
        "{custom_compact}"
    );
    app.ui_prefs.keymap.unbind(BindableAction::EnterManageMode);

    // Busy agent
    app.thread_store
        .thread_statuses
        .insert("t-agent".to_string(), "streaming".to_string());
    let busy_compact = render_screen(&mut app, 130, 24);
    let busy_line = busy_compact.lines().last().unwrap();
    assert!(
        busy_line.contains("Esc cancel · Ctrl+G manage"),
        "{busy_line}"
    );
    assert!(!busy_line.contains("Alt+Z sidebar"), "{busy_line}");
    app.thread_store
        .thread_statuses
        .insert("t-agent".to_string(), "idle".to_string());

    // Live and exited shell
    app.switch_thread("t-term");
    app.set_focus(FocusedPane::Terminal);
    let live_shell = render_screen(&mut app, 130, 24);
    assert!(
        live_shell.lines().last().unwrap().contains("Ctrl+G manage"),
        "{live_shell}"
    );
    apply_engine_event(
        &mut app,
        TuiEngineEvent::PtyExited {
            thread_id: "t-term".to_string(),
            exit_code: Some(0),
        },
    );
    let exited_shell = render_screen(&mut app, 130, 24);
    assert!(
        exited_shell
            .lines()
            .last()
            .unwrap()
            .contains("exited · Enter restart · Ctrl+G manage"),
        "{exited_shell}"
    );

    // Disabling compact_hints restores detailed hints with /:help and zero Alt+ defaults in both presets
    app.switch_thread("t-agent");
    app.set_focus(FocusedPane::Composer);
    app.ui_prefs.chrome_visibility.compact_hints = false;
    let detailed = render_screen(&mut app, 160, 24);
    let detailed_line = detailed.lines().last().unwrap();
    assert!(
        detailed_line.contains("Ctrl+G manage · Ctrl+Shift+P palette · Ctrl+G z sidebar"),
        "{detailed_line}"
    );
    assert!(!detailed_line.contains("Alt+"), "{detailed_line}");
    assert!(detailed_line.contains("/:help"), "{detailed_line}");
    assert!(!detailed_line.contains(" /help"), "{detailed_line}");

    app.ui_prefs.keymap.apply_keymap_command("macos").unwrap();
    let detailed_mac = render_screen(&mut app, 160, 24);
    let detailed_mac_line = detailed_mac.lines().last().unwrap();
    assert!(detailed_mac_line.contains("/:help"), "{detailed_mac_line}");
    assert!(!detailed_mac_line.contains(" /help"), "{detailed_mac_line}");
}

#[test]
fn footer_telemetry_mode_model_effort_colors_visibility_and_sandbox_pill() {
    let mut app = seed_agent_and_term_app();
    apply_engine_event(
        &mut app,
        TuiEngineEvent::AgentMetaUpdated {
            thread_id: "t-agent".to_string(),
            model: Some("Gemini 4 Neon".to_string()),
            mode: Some("Plan".to_string()),
            effort: Some("high".to_string()),
        },
    );
    apply_engine_event(
        &mut app,
        TuiEngineEvent::ContextUsageUpdated {
            thread_id: "t-agent".to_string(),
            usage: ContextUsage::new(12_000, 100_000),
        },
    );
    apply_engine_event(
        &mut app,
        TuiEngineEvent::SubagentUpdated {
            thread_id: "t-agent".to_string(),
            subagent: SubagentSnapshot {
                id: "sa-1".to_string(),
                role: "Researcher".to_string(),
                agent_type: "research".to_string(),
                model: None,
                activity: None,
                status: SubagentStatus::Running,
                started_at_ms: 0,
                completed_at_ms: None,
            },
        },
    );
    app.ui_prefs.sandbox_mode = true;
    app.ui_prefs.chrome_visibility.show_subagents = true;

    let mut terminal = Terminal::new(TestBackend::new(160, 26)).unwrap();
    draw_frame_mut(&mut terminal, &mut app).unwrap();
    let comp_inner = app
        .interaction
        .pane_rects
        .composer_inner
        .expect("composer_inner");
    let y = comp_inner.y + comp_inner.height;
    let screen = buffer_to_string(&terminal);
    let screen_lines: Vec<&str> = screen.lines().collect();
    let footer_line = screen_lines[y as usize];
    let last_line = screen_lines[screen_lines.len() - 1];

    assert!(last_line.contains("SANDBOX"), "{last_line}");
    assert!(last_line.contains("1 active subagent"), "{last_line}");
    assert!(footer_line.contains("⎇ feat/v08"), "{footer_line}");
    assert!(footer_line.contains("agy"), "{footer_line}");
    assert!(
        footer_line.contains("Plan · Gemini 4 Neon · high"),
        "{footer_line}"
    );
    assert!(footer_line.contains("ctx 12k/100k (12%)"), "{footer_line}");

    // Verify mode=accent_secondary, model=text, effort=muted colors on Composer bottom border
    let buf = terminal.backend().buffer();
    let find_col = |needle: &str| -> u16 {
        let byte_idx = footer_line
            .find(needle)
            .unwrap_or_else(|| panic!("missing {needle} in {footer_line}"));
        footer_line[..byte_idx].chars().count() as u16
    };
    let palette = &app.ui_prefs.theme_palette;
    assert_eq!(buf[(find_col("Plan"), y)].fg, palette.accent_secondary);
    assert_eq!(buf[(find_col("Gemini 4 Neon"), y)].fg, palette.text);
    assert_eq!(buf[(find_col("high"), y)].fg, palette.muted);

    // Suppress literal "agent" mode and "default" model while keeping effort
    apply_engine_event(
        &mut app,
        TuiEngineEvent::AgentMetaUpdated {
            thread_id: "t-agent".to_string(),
            model: Some("default".to_string()),
            mode: Some("agent".to_string()),
            effort: Some("medium".to_string()),
        },
    );
    let suppressed = render_screen(&mut app, 160, 26);
    let sup_y = {
        let ci = app
            .interaction
            .pane_rects
            .composer_inner
            .expect("composer_inner");
        (ci.y + ci.height) as usize
    };
    let sup_line = suppressed.lines().nth(sup_y).unwrap();
    assert!(!sup_line.contains(" · agent · "), "{sup_line}");
    assert!(!sup_line.contains("default ·"), "{sup_line}");
    assert!(
        sup_line.contains("medium · ⠋ 1 subagent · 0s"),
        "{sup_line}"
    );

    // Clearing stale meta with (None, None, None) removes entry completely
    apply_engine_event(
        &mut app,
        TuiEngineEvent::AgentMetaUpdated {
            thread_id: "t-agent".to_string(),
            model: None,
            mode: None,
            effort: None,
        },
    );
    assert!(!app.thread_store.thread_agent_meta.contains_key("t-agent"));
    let cleared = render_screen(&mut app, 160, 26);
    let cleared_y = {
        let ci = app
            .interaction
            .pane_rects
            .composer_inner
            .expect("composer_inner");
        (ci.y + ci.height) as usize
    };
    assert!(
        !cleared.lines().nth(cleared_y).unwrap().contains("medium"),
        "{cleared}"
    );

    // Re-seed meta and test every ChromeVisibilityPrefs boolean
    apply_engine_event(
        &mut app,
        TuiEngineEvent::AgentMetaUpdated {
            thread_id: "t-agent".to_string(),
            model: Some("claude-sonnet-4".to_string()),
            mode: Some("auto".to_string()),
            effort: Some("high".to_string()),
        },
    );
    app.ui_prefs.chrome_visibility = ChromeVisibilityPrefs {
        compact_hints: true,
        show_git_branch: false,
        show_provider: false,
        show_mode: false,
        show_model: false,
        show_effort: false,
        show_context_usage: false,
        show_footer_subagents: false,
        show_subagents: false,
        hide_zero_subagents: false,
        header_show_project: true,
        header_show_branch: false,
        header_show_model_mode: false,
        ..ChromeVisibilityPrefs::default()
    };
    let hidden_all = render_screen(&mut app, 160, 26);
    let hidden_y = {
        let ci = app
            .interaction
            .pane_rects
            .composer_inner
            .expect("composer_inner");
        (ci.y + ci.height) as usize
    };
    let hidden_lines: Vec<&str> = hidden_all.lines().collect();
    let hidden_footer = hidden_lines[hidden_y];
    let hidden_status = hidden_lines[hidden_lines.len() - 1];
    for absent in [
        "feat/v08",
        "agy",
        "auto",
        "claude-sonnet-4",
        "high",
        "ctx ",
        "1 active subagent",
    ] {
        assert!(
            !hidden_footer.contains(absent) && !hidden_status.contains(absent),
            "expected '{absent}' hidden in footer={hidden_footer} status={hidden_status}"
        );
    }

    // hide_zero_subagents suppresses "0 subagents" when show_footer_subagents=true and count==0
    app.thread_store.thread_subagents.remove("t-agent");
    app.ui_prefs.chrome_visibility.show_footer_subagents = true;
    app.ui_prefs.chrome_visibility.hide_zero_subagents = true;
    let zero_sa_hidden = render_screen(&mut app, 160, 26);
    assert!(
        !zero_sa_hidden
            .lines()
            .last()
            .unwrap()
            .contains("0 subagents"),
        "{zero_sa_hidden}"
    );
}

#[test]
fn configurable_transcript_header_project_branch_model_mode() {
    let mut app = seed_agent_and_term_app();
    apply_engine_event(
        &mut app,
        TuiEngineEvent::AgentMetaUpdated {
            thread_id: "t-agent".to_string(),
            model: Some("Gemini 4 Neon".to_string()),
            mode: Some("Plan".to_string()),
            effort: Some("high".to_string()),
        },
    );

    // Default: header_show_project=true, branch=false, model_mode=false
    let s1 = render_screen(&mut app, 140, 24);
    assert!(s1.contains("✦ org/grein "), "{s1}");
    assert!(!s1.contains("✦ org/grein · ⎇ feat/v08"), "{s1}");

    // Enable branch and model/mode in header
    app.ui_prefs.chrome_visibility.header_show_branch = true;
    app.ui_prefs.chrome_visibility.header_show_model_mode = true;
    let s2 = render_screen(&mut app, 140, 24);
    assert!(
        s2.contains("✦ org/grein · ⎇ feat/v08 · Plan/Gemini 4 Neon"),
        "{s2}"
    );

    // Disable header_show_project with generic title -> "Agent"
    app.ui_prefs.chrome_visibility.header_show_project = false;
    let s3 = render_screen(&mut app, 140, 24);
    assert!(
        s3.contains("✦ Agent · ⎇ feat/v08 · Plan/Gemini 4 Neon"),
        "{s3}"
    );

    // Custom name overrides generic "Agent" when header_show_project=false
    app.thread_store.threads[0].custom_name = Some("Auth Fix".to_string());
    let s4 = render_screen(&mut app, 140, 24);
    assert!(
        s4.contains("✦ [Auth Fix] · ⎇ feat/v08 · Plan/Gemini 4 Neon"),
        "{s4}"
    );
}

#[test]
fn settings_tab_checkboxes_keymap_profile_switching_and_scrolling() {
    let mut app = App::new();
    app.open_theme_picker_on_tab(SettingsModalTab::Settings);

    // Render on short terminal (80x14) to verify checkboxes and scrolling work without clipping
    let short_top = render_screen(&mut app, 80, 14);
    assert!(short_top.contains("Keymap profile"), "{short_top}");
    assert!(short_top.contains("Auto"), "{short_top}");
    assert!(
        short_top.contains("[ ] Interactive shell for ! commands"),
        "{short_top}"
    );

    // Navigate to Keymap profile (row 5 in Dynamic mode) and cycle Auto -> macOS -> Linux -> Auto
    for _ in 0..5 {
        app.handle_key_event(key(KeyCode::Down));
    }
    app.handle_key_event(key(KeyCode::Char(' ')));
    assert_eq!(app.ui_prefs.keymap_profile.as_deref(), Some("macos"));
    assert_eq!(app.ui_prefs.keymap.preset, KeymapPreset::MacOs);
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::SaveKeymapProfile {
            profile: Some("macos".to_string()),
        })
    );

    app.handle_key_event(key(KeyCode::Enter));
    assert_eq!(app.ui_prefs.keymap_profile.as_deref(), Some("linux"));
    assert_eq!(app.ui_prefs.keymap.preset, KeymapPreset::Standard);
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::SaveKeymapProfile {
            profile: Some("linux".to_string()),
        })
    );

    app.handle_key_event(key(KeyCode::Char(' ')));
    assert_eq!(app.ui_prefs.keymap_profile, None);
    assert_eq!(
        app.ui_prefs.keymap.preset,
        resolve_provider(None).preset_kind()
    );
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::SaveKeymapProfile { profile: None })
    );

    // Row 4: Interactive zsh for ! commands
    app.handle_key_event(key(KeyCode::Down));
    assert!(!app.ui_prefs.bang_interactive_shell);
    app.handle_key_event(key(KeyCode::Char(' ')));
    assert!(app.ui_prefs.bang_interactive_shell);
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::SaveBangInteractiveShell { interactive: true })
    );

    // Row 5: Footer Compact hints (true -> false)
    app.handle_key_event(key(KeyCode::Down));
    assert!(app.ui_prefs.chrome_visibility.compact_hints);
    app.handle_key_event(key(KeyCode::Char(' ')));
    assert!(!app.ui_prefs.chrome_visibility.compact_hints);
    assert!(matches!(
        app.pending_actions.pop_front(),
        Some(AppAction::SaveChromeVisibility { prefs }) if !prefs.compact_hints
    ));

    // Scroll to Header: Model / mode (two rows above Tool approvals) on short 80x14 terminal and toggle it
    app.handle_key_event(key(KeyCode::End));
    app.handle_key_event(key(KeyCode::Up));
    app.handle_key_event(key(KeyCode::Up));
    app.handle_key_event(key(KeyCode::Up));
    let short_bottom = render_screen(&mut app, 80, 14);
    assert!(short_bottom.contains("[ ] Model / mode"), "{short_bottom}");
    assert!(!app.ui_prefs.chrome_visibility.header_show_model_mode);
    app.handle_key_event(key(KeyCode::Enter));
    assert!(app.ui_prefs.chrome_visibility.header_show_model_mode);
    assert!(matches!(
        app.pending_actions.pop_front(),
        Some(AppAction::SaveChromeVisibility { prefs }) if prefs.header_show_model_mode
    ));
}

#[tokio::test]
async fn runner_loads_and_persists_chrome_keymap_bang_shell_and_commands_completion() {
    struct MockEngine {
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
                    agent_provider: Some("agy".to_string()),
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
    }

    let store = Arc::new(UserPrefsStore::in_memory().expect("in-memory prefs"));
    store
        .set_chrome_visibility(&ChromeVisibilityPrefs {
            compact_hints: false,
            header_show_branch: true,
            ..ChromeVisibilityPrefs::default()
        })
        .unwrap();
    store.set_keymap_profile(Some("macos")).unwrap();
    store.set_bang_interactive_shell(true).unwrap();

    let engine = Arc::new(MockEngine {
        events_tx: Mutex::new(None),
    });
    let services = TuiServices::default()
        .with_sandbox_mode(true)
        .with_preference_repo(Arc::clone(&store) as Arc<dyn PreferenceRepository>);

    let terminal = Terminal::new(TestBackend::new(120, 26)).unwrap();
    let mut app = App::new();
    app.composer.input_buffer = "/rev".to_string();
    app.composer.cursor_position = 4;

    let (ev_tx, ev_rx) = mpsc::unbounded_channel();
    let handle = tokio::spawn(async move {
        let mut term = terminal;
        run_with_engine_events_and_services(&mut term, app, engine, services, ev_rx)
            .await
            .unwrap();
        term
    });

    // Wait for runner loop to subscribe and draw initial frame, then emit AgentCommandsUpdated
    tokio::time::sleep(std::time::Duration::from_millis(60)).await;
    // Queue Save actions via key events in Settings modal
    ev_tx.send(Event::Key(ctrl('g'))).unwrap();
    ev_tx.send(Event::Key(key(KeyCode::Char(':')))).unwrap();
    for ch in "settings".chars() {
        ev_tx.send(Event::Key(key(KeyCode::Char(ch)))).unwrap();
    }
    ev_tx.send(Event::Key(key(KeyCode::Enter))).unwrap();
    // Move to Keymap profile (row 5 in Dynamic mode): macos -> linux
    for _ in 0..5 {
        ev_tx.send(Event::Key(key(KeyCode::Down))).unwrap();
    }
    ev_tx.send(Event::Key(key(KeyCode::Char(' ')))).unwrap();
    // Move to Interactive zsh (row 4): true -> false
    ev_tx.send(Event::Key(key(KeyCode::Down))).unwrap();
    ev_tx.send(Event::Key(key(KeyCode::Char(' ')))).unwrap();
    // Move to Footer Compact hints (row 5): false -> true
    ev_tx.send(Event::Key(key(KeyCode::Down))).unwrap();
    ev_tx.send(Event::Key(key(KeyCode::Char(' ')))).unwrap();
    ev_tx.send(Event::Key(key(KeyCode::Esc))).unwrap();
    ev_tx.send(Event::Key(ctrl('c'))).unwrap();

    let term = handle.await.unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;

    let screen = buffer_to_string(&term);
    assert!(
        screen.contains("SANDBOX"),
        "SANDBOX pill missing:\n{screen}"
    );
    assert_eq!(store.keymap_profile().unwrap().as_deref(), Some("linux"));
    assert!(!store.bang_interactive_shell().unwrap());
    assert!(store.chrome_visibility().unwrap().compact_hints);
    assert!(store.chrome_visibility().unwrap().header_show_branch);
}

#[test]
fn agent_commands_updated_syncs_composer_completion_immediately() {
    let mut app = App::new();
    apply_hydrated_session(
        &mut app,
        &HydratedSession {
            active_thread_id: "t-1".to_string(),
            threads: vec![HydratedThread {
                id: "t-1".to_string(),
                title: "Main".to_string(),
                custom_name: None,
                agent_provider: None,
                turns: Vec::new(),
                ..HydratedThread::default()
            }],
        },
    );
    app.set_focus(FocusedPane::Composer);
    app.composer.input_buffer = "/rev".to_string();
    app.composer.cursor_position = 4;
    assert!(app.composer.composer_completion.is_none());

    apply_engine_event(
        &mut app,
        TuiEngineEvent::AgentCommandsUpdated {
            thread_id: "t-1".to_string(),
            commands: vec![AgentSlashCommand {
                name: "review".to_string(),
                description: "Review changes".to_string(),
                arg_hint: None,
            }],
        },
    );
    let completion = app
        .composer
        .composer_completion
        .as_ref()
        .expect("AgentCommandsUpdated must sync_composer_completion");
    assert!(completion.matches.iter().any(|m| m.full_text == "/review"));
}

#[test]
fn settings_keymap_profile_switch_preserves_custom_bind_overrides() {
    let mut app = App::new();
    app.submit_composer_prompt("/:bind help f5");
    app.submit_composer_prompt("/:bind toggle_zoom none");
    app.submit_composer_prompt("/:bind enter_manage_mode ctrl+space");
    assert_eq!(app.ui_prefs.keymap.display_for(BindableAction::Help), "F5");
    assert!(app
        .ui_prefs
        .keymap
        .chords_for(BindableAction::ToggleZoom)
        .is_empty());
    assert_eq!(
        app.ui_prefs
            .keymap
            .display_for(BindableAction::EnterManageMode),
        "Ctrl+Space"
    );

    app.open_theme_picker_on_tab(SettingsModalTab::Settings);
    for _ in 0..5 {
        app.handle_key_event(key(KeyCode::Down));
    }

    // Cycle Auto -> macOS -> Linux -> Auto
    for expected_preset in [
        KeymapPreset::MacOs,
        KeymapPreset::Standard,
        resolve_provider(None).preset_kind(),
    ] {
        app.handle_key_event(key(KeyCode::Char(' ')));
        assert_eq!(app.ui_prefs.keymap.preset, expected_preset);
        assert_eq!(app.ui_prefs.keymap.display_for(BindableAction::Help), "F5");
        assert!(app
            .ui_prefs
            .keymap
            .chords_for(BindableAction::ToggleZoom)
            .is_empty());
        assert_eq!(
            app.ui_prefs
                .keymap
                .display_for(BindableAction::EnterManageMode),
            "Ctrl+Space"
        );
    }
}

#[test]
fn help_modal_notes_v08_features_and_fits_110x30() {
    let mut app = App::new();
    app.modals.active = Some(grein_tui::app::OverlayModal::Help(Default::default()));
    let screen = render_screen(&mut app, 110, 30);
    assert_eq!(
        app.modals.help().map_or(0, |h| h.max_scroll),
        0,
        "help modal must fit 110x30:\n{screen}"
    );
    for expected in [
        "/:<cmd>",
        "/:theme",
        "/:sidebar",
        "/:bind",
        "/:keymap",
        "/:agent",
        "/:model",
        "/:mode",
        "/:effort",
        "/:root",
        "/:fork",
        "/:group",
        "/:join",
        "/:term --root",
        "/:cd",
        "/:wt",
        "/:prune",
        "/:clear",
        "/:btw",
        "/:ask",
        "/:copy",
        "/:usage",
        "/:commands",
        "/:zoom",
        "/:quit",
        "Ctrl+V",
        "Footer/Header",
        "--sandbox",
    ] {
        assert!(
            screen.contains(expected),
            "Help modal missing {expected:?}:\n{screen}"
        );
    }
    assert!(
        !screen.contains("/clear"),
        "Help modal should use /:clear only:\n{screen}"
    );
    assert!(
        !screen.contains(" /btw"),
        "Help modal should use /:btw only:\n{screen}"
    );
    assert!(
        !screen.contains(" /ask"),
        "Help modal should use /:ask only:\n{screen}"
    );
    let _ = BTreeMap::<String, String>::new();
    let _ = PtyScreenSnapshot::default();
}

#[test]
fn footer_active_subagent_count_decoupled_from_pane_strip_and_excludes_finished() {
    let mut app = seed_agent_and_term_app();
    assert!(!app.ui_prefs.chrome_visibility.show_subagents);
    assert!(app.ui_prefs.chrome_visibility.show_footer_subagents);

    // 1 Running + 1 Completed + 1 Failed -> global footer shows "1 active subagent" in accent, pane strip hidden
    for (id, role, status) in [
        ("sa-1", "Alpha", SubagentStatus::Running),
        ("sa-2", "Beta", SubagentStatus::Completed),
        ("sa-3", "Gamma", SubagentStatus::Failed),
    ] {
        apply_engine_event(
            &mut app,
            TuiEngineEvent::SubagentUpdated {
                thread_id: "t-agent".to_string(),
                subagent: SubagentSnapshot {
                    id: id.to_string(),
                    role: role.to_string(),
                    agent_type: "research".to_string(),
                    model: None,
                    activity: None,
                    status,
                    started_at_ms: 0,
                    completed_at_ms: None,
                },
            },
        );
    }

    let mut term = Terminal::new(TestBackend::new(140, 24)).unwrap();
    draw_frame_mut(&mut term, &mut app).unwrap();
    let screen1 = buffer_to_string(&term);
    let last1 = screen1.lines().last().unwrap();
    assert!(
        !screen1.contains("Agent(research:"),
        "strip must stay hidden:\n{screen1}"
    );
    assert!(last1.contains("1 active subagent"), "{last1}");
    let col1 = last1[..last1.find("1 active subagent").unwrap()]
        .chars()
        .count() as u16;
    assert_eq!(
        term.backend().buffer()[(col1, 23)].fg,
        app.ui_prefs.theme_palette.accent
    );

    // Add a second Running subagent -> "2 active subagents"
    apply_engine_event(
        &mut app,
        TuiEngineEvent::SubagentUpdated {
            thread_id: "t-agent".to_string(),
            subagent: SubagentSnapshot {
                id: "sa-4".to_string(),
                role: "Delta".to_string(),
                agent_type: "research".to_string(),
                model: None,
                activity: None,
                status: SubagentStatus::Running,
                started_at_ms: 0,
                completed_at_ms: None,
            },
        },
    );
    draw_frame_mut(&mut term, &mut app).unwrap();
    let screen2 = buffer_to_string(&term);
    let last2 = screen2.lines().last().unwrap();
    assert!(last2.contains("2 active subagents"), "{last2}");

    // Mark both Running subagents Completed -> shows "0 subagents" in muted
    for (id, role) in [("sa-1", "Alpha"), ("sa-4", "Delta")] {
        apply_engine_event(
            &mut app,
            TuiEngineEvent::SubagentUpdated {
                thread_id: "t-agent".to_string(),
                subagent: SubagentSnapshot {
                    id: id.to_string(),
                    role: role.to_string(),
                    agent_type: "research".to_string(),
                    model: None,
                    activity: None,
                    status: SubagentStatus::Completed,
                    started_at_ms: 0,
                    completed_at_ms: None,
                },
            },
        );
    }
    draw_frame_mut(&mut term, &mut app).unwrap();
    let screen0 = buffer_to_string(&term);
    let last0 = screen0.lines().last().unwrap();
    assert!(last0.contains("0 subagents"), "{last0}");
    let col0 = last0[..last0.find("0 subagents").unwrap()].chars().count() as u16;
    assert_eq!(
        term.backend().buffer()[(col0, 23)].fg,
        app.ui_prefs.theme_palette.muted
    );

    // hide_zero_subagents hides "0 subagents" when only completed/failed exist
    app.ui_prefs.chrome_visibility.hide_zero_subagents = true;
    let hidden_zero = render_screen(&mut app, 140, 24);
    assert!(
        !hidden_zero.lines().last().unwrap().contains("subagent"),
        "{hidden_zero}"
    );

    // Turning off show_footer_subagents hides even when Running subagents exist
    app.ui_prefs.chrome_visibility.hide_zero_subagents = false;
    app.ui_prefs.chrome_visibility.show_footer_subagents = false;
    apply_engine_event(
        &mut app,
        TuiEngineEvent::SubagentUpdated {
            thread_id: "t-agent".to_string(),
            subagent: SubagentSnapshot {
                id: "sa-5".to_string(),
                role: "Epsilon".to_string(),
                agent_type: "research".to_string(),
                model: None,
                activity: None,
                status: SubagentStatus::Running,
                started_at_ms: 0,
                completed_at_ms: None,
            },
        },
    );
    let hidden_footer = render_screen(&mut app, 140, 24);
    assert!(
        !hidden_footer.lines().last().unwrap().contains("subagent"),
        "{hidden_footer}"
    );
}
