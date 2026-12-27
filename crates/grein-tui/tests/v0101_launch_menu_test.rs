use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyEventState, KeyModifiers};
use grein_tui::{
    render_launch_menu, run_launch_menu_with_tty_check, LaunchMenuAction, LaunchMenuOptions,
    LaunchMenuProfileOption, LaunchMenuSelection, LaunchMenuState, ThemePalette, ThemePreset,
};
use ratatui::backend::TestBackend;
use ratatui::Terminal;

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn ctrl(ch: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(ch), KeyModifiers::CONTROL)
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

fn sample_profiles() -> Vec<LaunchMenuProfileOption> {
    vec![
        LaunchMenuProfileOption {
            name: "default".to_string(),
            badge: None,
            badge_tone: Some("info".to_string()),
            backend: "host".to_string(),
            mcp_count: 0,
            prompt_on_enter: false,
            is_default: true,
            description: None,
        },
        LaunchMenuProfileOption {
            name: "prod-ro".to_string(),
            badge: Some("PROD-RO".to_string()),
            badge_tone: Some("warning".to_string()),
            backend: "host".to_string(),
            mcp_count: 2,
            prompt_on_enter: true,
            is_default: false,
            description: Some("Read-only production profile".to_string()),
        },
        LaunchMenuProfileOption {
            name: "container-dev".to_string(),
            badge: Some("PODMAN".to_string()),
            badge_tone: Some("accent".to_string()),
            backend: "podman".to_string(),
            mcp_count: 1,
            prompt_on_enter: false,
            is_default: false,
            description: Some("Isolated container workspace".to_string()),
        },
    ]
}

#[test]
fn state_initializes_from_options_and_preseeds_profile() {
    let opts = LaunchMenuOptions {
        server_running: true,
        initial_sandbox: true,
        initial_start_in_agent: true,
        initial_profile: Some("PROD-RO".to_string()),
        profiles: sample_profiles(),
        theme: ThemePalette::default(),
    };
    let state = LaunchMenuState::new(opts);
    assert_eq!(
        state.selection(),
        LaunchMenuSelection {
            sandbox: true,
            start_in_agent: true,
            profile: Some("prod-ro".to_string()),
        }
    );
    assert_eq!(state.focus_row, 0);
}

#[test]
fn state_falls_back_to_builtin_default_when_profiles_empty() {
    let state = LaunchMenuState::new(LaunchMenuOptions::default());
    assert_eq!(state.profiles.len(), 1);
    assert_eq!(state.profiles[0].name, "default");
    assert_eq!(
        state.selection(),
        LaunchMenuSelection {
            sandbox: false,
            start_in_agent: false,
            profile: Some("default".to_string()),
        }
    );
}

#[test]
fn key_navigation_toggles_modes_and_selects_profile() {
    let mut state = LaunchMenuState::new(LaunchMenuOptions {
        server_running: false,
        initial_sandbox: false,
        initial_start_in_agent: false,
        initial_profile: None,
        profiles: sample_profiles(),
        theme: ThemePalette::default(),
    });

    // Release events are ignored.
    let release = KeyEvent {
        code: KeyCode::Enter,
        modifiers: KeyModifiers::NONE,
        kind: KeyEventKind::Release,
        state: KeyEventState::NONE,
    };
    assert_eq!(state.handle_key(release), LaunchMenuAction::Continue);

    // Row 0 (Launch Mode): Right -> Sandbox, Left -> Server, Space -> toggle.
    assert_eq!(
        state.handle_key(key(KeyCode::Right)),
        LaunchMenuAction::Continue
    );
    assert!(state.sandbox);
    assert_eq!(
        state.handle_key(key(KeyCode::Left)),
        LaunchMenuAction::Continue
    );
    assert!(!state.sandbox);
    assert_eq!(
        state.handle_key(key(KeyCode::Char(' '))),
        LaunchMenuAction::Continue
    );
    assert!(state.sandbox);

    // Move down to Row 1 (Start Pane) via j and toggle to Agent.
    assert_eq!(
        state.handle_key(key(KeyCode::Char('j'))),
        LaunchMenuAction::Continue
    );
    assert_eq!(state.focus_row, 1);
    assert_eq!(
        state.handle_key(key(KeyCode::Right)),
        LaunchMenuAction::Continue
    );
    assert!(state.start_in_agent);

    // Move down twice to prod-ro (Row 3) and confirm with Enter.
    assert_eq!(
        state.handle_key(key(KeyCode::Down)),
        LaunchMenuAction::Continue
    );
    assert_eq!(
        state.handle_key(key(KeyCode::Down)),
        LaunchMenuAction::Continue
    );
    assert_eq!(state.focus_row, 3);
    assert_eq!(
        state.handle_key(key(KeyCode::Enter)),
        LaunchMenuAction::Confirm
    );
    assert_eq!(
        state.selection(),
        LaunchMenuSelection {
            sandbox: true,
            start_in_agent: true,
            profile: Some("prod-ro".to_string()),
        }
    );

    // Space on profile row marks selection without confirming; Left/Right cycles profiles.
    assert_eq!(
        state.handle_key(key(KeyCode::Down)),
        LaunchMenuAction::Continue
    );
    assert_eq!(state.focus_row, 4);
    assert_eq!(
        state.handle_key(key(KeyCode::Char(' '))),
        LaunchMenuAction::Continue
    );
    assert_eq!(state.selection().profile.as_deref(), Some("container-dev"));
    assert_eq!(
        state.handle_key(key(KeyCode::Left)),
        LaunchMenuAction::Continue
    );
    assert_eq!(state.selection().profile.as_deref(), Some("prod-ro"));
    assert_eq!(state.focus_row, 3);

    // Up/k moves back up to Start Pane and Launch Mode.
    assert_eq!(
        state.handle_key(key(KeyCode::Char('k'))),
        LaunchMenuAction::Continue
    );
    assert_eq!(
        state.handle_key(key(KeyCode::Up)),
        LaunchMenuAction::Continue
    );
    assert_eq!(
        state.handle_key(key(KeyCode::Up)),
        LaunchMenuAction::Continue
    );
    assert_eq!(state.focus_row, 0);
}

#[test]
fn esc_q_and_ctrl_c_cancel() {
    let mut state = LaunchMenuState::new(LaunchMenuOptions::default());
    assert_eq!(
        state.handle_key(key(KeyCode::Esc)),
        LaunchMenuAction::Cancel
    );
    assert_eq!(
        state.handle_key(key(KeyCode::Char('q'))),
        LaunchMenuAction::Cancel
    );
    assert_eq!(state.handle_key(ctrl('c')), LaunchMenuAction::Cancel);
}

#[test]
fn test_backend_renders_sections_badges_server_status_and_descriptions() {
    let theme = ThemePalette::from_preset(ThemePreset::TokyoNight);

    // 1. Auto-start server state
    let mut state = LaunchMenuState::new(LaunchMenuOptions {
        server_running: false,
        initial_sandbox: false,
        initial_start_in_agent: false,
        initial_profile: Some("prod-ro".to_string()),
        profiles: sample_profiles(),
        theme: theme.clone(),
    });
    let mut terminal = Terminal::new(TestBackend::new(84, 20)).unwrap();
    terminal
        .draw(|f| render_launch_menu(f, f.area(), &state, &theme))
        .unwrap();
    let screen = render_screen(&terminal);
    assert!(screen.contains("Grein Launch"), "{screen}");
    assert!(screen.contains("Server [auto-start]"), "{screen}");
    assert!(screen.contains("Sandbox"), "{screen}");
    assert!(screen.contains("Shell"), "{screen}");
    assert!(screen.contains("Agent"), "{screen}");
    assert!(screen.contains("default"), "{screen}");
    assert!(screen.contains("[PROD-RO]"), "{screen}");
    assert!(screen.contains("prod-ro"), "{screen}");
    assert!(screen.contains("2 mcp"), "{screen}");
    assert!(screen.contains("guard"), "{screen}");
    assert!(screen.contains("[PODMAN]"), "{screen}");
    assert!(screen.contains("podman"), "{screen}");
    assert!(screen.contains("Read-only production profile"), "{screen}");

    // 2. Running server state + small terminal area safety
    state.server_running = true;
    let mut small = Terminal::new(TestBackend::new(48, 12)).unwrap();
    small
        .draw(|f| render_launch_menu(f, f.area(), &state, &theme))
        .unwrap();
    let small_screen = render_screen(&small);
    assert!(small_screen.contains("Server [running]"), "{small_screen}");

    // 3. Zero-sized terminal does not panic.
    let mut zero = Terminal::new(TestBackend::new(0, 0)).unwrap();
    zero.draw(|f| render_launch_menu(f, f.area(), &state, &theme))
        .unwrap();
}

#[test]
fn run_launch_menu_requires_interactive_tty() {
    let err_stdin = run_launch_menu_with_tty_check(LaunchMenuOptions::default(), false, true)
        .expect_err("non-TTY stdin must return Unsupported");
    assert_eq!(err_stdin.kind(), std::io::ErrorKind::Unsupported);

    let err_stdout = run_launch_menu_with_tty_check(LaunchMenuOptions::default(), true, false)
        .expect_err("non-TTY stdout must return Unsupported");
    assert_eq!(err_stdout.kind(), std::io::ErrorKind::Unsupported);
}

#[test]
fn launch_menu_rejects_super_handles_shift_tab_hl_profile_cycle_and_small_terminal() {
    let theme = ThemePalette::from_preset(ThemePreset::TokyoNight);
    let mut state = LaunchMenuState::new(LaunchMenuOptions {
        server_running: true,
        initial_sandbox: false,
        initial_start_in_agent: false,
        initial_profile: Some("default".to_string()),
        profiles: sample_profiles(),
        theme: theme.clone(),
    });

    // Rejects SUPER/META/HYPER
    assert_eq!(
        state.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::SUPER)),
        LaunchMenuAction::Continue
    );
    assert_eq!(
        state.handle_key(KeyEvent::new(KeyCode::Char('q'), KeyModifiers::META)),
        LaunchMenuAction::Continue
    );

    // Tab+SHIFT acts as BackTab
    assert_eq!(state.focus_row, 0);
    assert_eq!(
        state.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::SHIFT)),
        LaunchMenuAction::Continue
    );
    assert_eq!(state.focus_row, state.row_count() - 1);

    // h/l toggle LaunchMode and StartPane, and cycle profiles from focused row index
    state.focus_row = 0;
    state.handle_key(key(KeyCode::Char('l')));
    assert!(state.sandbox);
    state.handle_key(key(KeyCode::Char('h')));
    assert!(!state.sandbox);

    // Focus row 3 (prod-ro, idx=1) while selected_profile_idx is still 0 (default):
    // pressing 'l' cycles from focused idx 1 -> 2 (container-dev)
    state.focus_row = 3;
    assert_eq!(state.selected_profile_idx, 0);
    state.handle_key(key(KeyCode::Char('l')));
    assert_eq!(state.selected_profile_idx, 2);
    assert_eq!(state.focus_row, 4);

    // Small terminal height=6 / width=48 renders toggles + profile + background theme.bg
    let mut small = Terminal::new(TestBackend::new(48, 6)).unwrap();
    small
        .draw(|f| render_launch_menu(f, f.area(), &state, &theme))
        .unwrap();
    let small_screen = render_screen(&small);
    assert!(
        small_screen.contains("Sandbox"),
        "Sandbox clipped:\n{small_screen}"
    );
    assert!(
        small_screen.contains("default") || small_screen.contains("container-dev"),
        "No profile rendered at height 6:\n{small_screen}"
    );
    assert_eq!(small.backend().buffer()[(0, 0)].bg, theme.bg);
}
