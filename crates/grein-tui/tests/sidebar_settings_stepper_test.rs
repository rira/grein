use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use grein_tui::app::{
    App, AppAction, SidebarMode, SIDEBAR_DEFAULT_FIXED_PCT, SIDEBAR_DEFAULT_MAX_PCT,
    SIDEBAR_DEFAULT_MIN_PCT,
};
use grein_tui::engine_port::{HydratedSession, HydratedThread};
use grein_tui::render::{compute_sidebar_width, render_app_mut};
use grein_tui::runner::apply_hydrated_session;
use grein_tui::theme::SettingsModalTab;
use ratatui::backend::TestBackend;
use ratatui::Terminal;

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn shift(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::SHIFT)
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

fn drain_save_prefs(app: &mut App) -> Vec<(String, String)> {
    let mut prefs = Vec::new();
    while let Some(action) = app.pending_actions.pop_front() {
        if let AppAction::SaveUiPreference { key, value } = action {
            prefs.push((key, value));
        }
    }
    prefs
}

#[test]
fn contextual_rows_swap_cleanly_between_dynamic_and_fixed_modes() {
    let mut app = App::new();
    app.open_theme_picker_on_tab(SettingsModalTab::Settings);

    let dynamic_screen = render_screen(&mut app, 96, 26);
    assert!(
        dynamic_screen.contains("Sidebar width mode"),
        "{dynamic_screen}"
    );
    assert!(
        dynamic_screen.contains("dynamic (18%..32%)"),
        "{dynamic_screen}"
    );
    assert!(
        dynamic_screen.contains("Dynamic min width"),
        "{dynamic_screen}"
    );
    assert!(dynamic_screen.contains("◀ 18% ▶"), "{dynamic_screen}");
    assert!(
        dynamic_screen.contains("Dynamic max width"),
        "{dynamic_screen}"
    );
    assert!(dynamic_screen.contains("◀ 32% ▶"), "{dynamic_screen}");
    assert!(!dynamic_screen.contains("Fixed width"), "{dynamic_screen}");
    let dynamic_count = app.interaction.settings_modal_hit_map.unwrap().item_count;

    // Move to Sidebar width mode (row 1) and toggle Dynamic -> Fixed
    app.handle_key_event(key(KeyCode::Down));
    app.handle_key_event(key(KeyCode::Enter));
    assert_eq!(app.ui_prefs.sidebar_layout.mode, SidebarMode::Fixed);
    assert_eq!(
        drain_save_prefs(&mut app),
        vec![("sidebar_mode".to_string(), "fixed".to_string())]
    );

    let fixed_screen = render_screen(&mut app, 96, 26);
    assert!(fixed_screen.contains("fixed (30 cols)"), "{fixed_screen}");
    assert!(fixed_screen.contains("Fixed width"), "{fixed_screen}");
    assert!(fixed_screen.contains("◀ 30 cols ▶"), "{fixed_screen}");
    assert!(
        !fixed_screen.contains("Dynamic min width"),
        "{fixed_screen}"
    );
    assert!(
        !fixed_screen.contains("Dynamic max width"),
        "{fixed_screen}"
    );
    let fixed_count = app.interaction.settings_modal_hit_map.unwrap().item_count;
    assert_eq!(fixed_count + 1, dynamic_count);

    // Toggle Fixed -> Dynamic back
    app.handle_key_event(key(KeyCode::Char(' ')));
    assert_eq!(app.ui_prefs.sidebar_layout.mode, SidebarMode::Dynamic);
    let back_screen = render_screen(&mut app, 96, 26);
    assert!(back_screen.contains("Dynamic min width"), "{back_screen}");
    assert!(back_screen.contains("Dynamic max width"), "{back_screen}");
    assert!(!back_screen.contains("Fixed width"), "{back_screen}");

    // Clamping: if selection is at the very last row in Dynamic mode and SidebarWidthMode toggles to Fixed,
    // settings_selected must clamp safely to the shorter Fixed list without panicking.
    app.handle_key_event(key(KeyCode::End));
    assert_eq!(
        app.theme_picker().unwrap().settings_selected,
        dynamic_count - 1
    );
    app.ui_prefs.sidebar_layout.mode = SidebarMode::Fixed;
    let clamped_screen = render_screen(&mut app, 96, 26);
    assert!(
        clamped_screen.contains("Tool approvals"),
        "{clamped_screen}"
    );

    // Verify programmatic toggle from Dynamic -> Fixed clamps settings_selected
    app.ui_prefs.sidebar_layout.mode = SidebarMode::Dynamic;
    app.handle_key_event(key(KeyCode::End));
    assert_eq!(
        app.theme_picker().unwrap().settings_selected,
        dynamic_count - 1
    );
    app.handle_key_event(key(KeyCode::Home));
    app.handle_key_event(key(KeyCode::Down));
    app.handle_key_event(key(KeyCode::Enter));
    assert_eq!(app.ui_prefs.sidebar_layout.mode, SidebarMode::Fixed);
    let fixed_top_screen = render_screen(&mut app, 96, 26);
    assert!(
        fixed_top_screen.contains("Fixed width"),
        "{fixed_top_screen}"
    );
}

#[test]
fn fixed_width_stepper_keys_wrap_reset_and_update_live_sidebar_width() {
    let mut app = App::new();
    app.open_theme_picker_on_tab(SettingsModalTab::Settings);

    // Row 1: Sidebar width mode -> Fixed
    app.handle_key_event(key(KeyCode::Down));
    app.handle_key_event(key(KeyCode::Enter));
    drain_save_prefs(&mut app);

    // Row 2: Fixed width (initially None / 30 cols)
    app.handle_key_event(key(KeyCode::Down));
    let stepper_screen = render_screen(&mut app, 96, 26);
    assert!(
        stepper_screen
            .contains("←/→ ±1% · Shift+←/→ ±5% · Enter +5% · r Reset · Tab Tabs · Esc Close"),
        "{stepper_screen}"
    );
    assert!(stepper_screen.contains("◀ 30 cols ▶"), "{stepper_screen}");

    // Enter when fixed_pct is None sets SIDEBAR_DEFAULT_FIXED_PCT (25%)
    app.handle_key_event(key(KeyCode::Enter));
    assert_eq!(
        app.ui_prefs.sidebar_layout.fixed_pct,
        Some(SIDEBAR_DEFAULT_FIXED_PCT)
    );
    assert_eq!(
        drain_save_prefs(&mut app),
        vec![("sidebar_fixed_pct".to_string(), "25".to_string())]
    );
    assert_eq!(compute_sidebar_width(&app, 100), 25);

    // Right (+1%) and Left (-1%)
    app.handle_key_event(key(KeyCode::Right));
    assert_eq!(app.ui_prefs.sidebar_layout.fixed_pct, Some(26));
    assert_eq!(
        drain_save_prefs(&mut app),
        vec![("sidebar_fixed_pct".to_string(), "26".to_string())]
    );
    assert_eq!(compute_sidebar_width(&app, 100), 26);

    app.handle_key_event(key(KeyCode::Left));
    assert_eq!(app.ui_prefs.sidebar_layout.fixed_pct, Some(25));
    assert_eq!(compute_sidebar_width(&app, 100), 25);
    drain_save_prefs(&mut app);

    // Shift+Right (+5%) and Shift+Left (-5%)
    app.handle_key_event(shift(KeyCode::Right));
    assert_eq!(app.ui_prefs.sidebar_layout.fixed_pct, Some(30));
    assert_eq!(compute_sidebar_width(&app, 100), 30);

    app.handle_key_event(shift(KeyCode::Left));
    assert_eq!(app.ui_prefs.sidebar_layout.fixed_pct, Some(25));
    drain_save_prefs(&mut app);

    // '+', '=', '-' keys
    app.handle_key_event(key(KeyCode::Char('=')));
    assert_eq!(app.ui_prefs.sidebar_layout.fixed_pct, Some(26));
    app.handle_key_event(key(KeyCode::Char('+')));
    assert_eq!(app.ui_prefs.sidebar_layout.fixed_pct, Some(27));
    app.handle_key_event(shift(KeyCode::Char('+')));
    assert_eq!(app.ui_prefs.sidebar_layout.fixed_pct, Some(28));
    app.handle_key_event(key(KeyCode::Char('-')));
    assert_eq!(app.ui_prefs.sidebar_layout.fixed_pct, Some(27));
    app.handle_key_event(key(KeyCode::Char('-')));
    assert_eq!(app.ui_prefs.sidebar_layout.fixed_pct, Some(26));
    drain_save_prefs(&mut app);

    // Space (+5% step)
    app.handle_key_event(key(KeyCode::Char(' ')));
    assert_eq!(app.ui_prefs.sidebar_layout.fixed_pct, Some(31));

    // Step to 60 and verify clamping + Enter wrap to 10
    for _ in 0..7 {
        app.handle_key_event(shift(KeyCode::Right));
    }
    assert_eq!(app.ui_prefs.sidebar_layout.fixed_pct, Some(60));
    app.handle_key_event(key(KeyCode::Right));
    assert_eq!(app.ui_prefs.sidebar_layout.fixed_pct, Some(60));

    app.handle_key_event(key(KeyCode::Enter));
    assert_eq!(app.ui_prefs.sidebar_layout.fixed_pct, Some(10));
    app.handle_key_event(key(KeyCode::Left));
    assert_eq!(app.ui_prefs.sidebar_layout.fixed_pct, Some(10));
    drain_save_prefs(&mut app);

    // 'r' reset restores SIDEBAR_DEFAULT_FIXED_PCT (25%)
    app.handle_key_event(key(KeyCode::Char('r')));
    assert_eq!(
        app.ui_prefs.sidebar_layout.fixed_pct,
        Some(SIDEBAR_DEFAULT_FIXED_PCT)
    );
    assert_eq!(
        drain_save_prefs(&mut app),
        vec![("sidebar_fixed_pct".to_string(), "25".to_string())]
    );
    let updated_screen = render_screen(&mut app, 96, 26);
    assert!(updated_screen.contains("fixed (25%)"), "{updated_screen}");
    assert!(updated_screen.contains("◀ 25% ▶"), "{updated_screen}");
}

#[test]
fn dynamic_min_and_max_steppers_preserve_invariants_and_update_live_width() {
    let mut app = App::new();
    apply_hydrated_session(
        &mut app,
        &HydratedSession {
            active_thread_id: "t-1".to_string(),
            threads: vec![HydratedThread {
                id: "t-1".to_string(),
                title: "Short".to_string(),
                custom_name: None,
                agent_provider: None,
                turns: Vec::new(),
                ..HydratedThread::default()
            }],
        },
    );
    app.open_theme_picker_on_tab(SettingsModalTab::Settings);

    // Row 2: Dynamic min width (starts at 18%)
    app.handle_key_event(key(KeyCode::Down));
    app.handle_key_event(key(KeyCode::Down));
    let min_screen = render_screen(&mut app, 96, 26);
    assert!(
        min_screen.contains("←/→ ±1% · Shift+←/→ ±5% · Enter +5% · r Reset · Tab Tabs · Esc Close"),
        "{min_screen}"
    );
    assert_eq!(compute_sidebar_width(&app, 200), 36); // 18% of 200

    app.handle_key_event(key(KeyCode::Right));
    assert_eq!(app.ui_prefs.sidebar_layout.min_pct, 19);
    assert_eq!(compute_sidebar_width(&app, 200), 38); // 19% of 200
    assert_eq!(
        drain_save_prefs(&mut app),
        vec![("sidebar_min_pct".to_string(), "19".to_string())]
    );

    // Raising min_pct above max_pct (32) syncs max_pct upward and persists both keys
    for _ in 0..3 {
        app.handle_key_event(shift(KeyCode::Right));
    }
    assert_eq!(app.ui_prefs.sidebar_layout.min_pct, 34);
    assert_eq!(app.ui_prefs.sidebar_layout.max_pct, 34);
    let saved = drain_save_prefs(&mut app);
    assert!(saved.contains(&("sidebar_min_pct".to_string(), "34".to_string())));
    assert!(saved.contains(&("sidebar_max_pct".to_string(), "34".to_string())));

    // Stepping min_pct to 50 and pressing Enter wraps back to 10 (leaving max_pct at 50)
    for _ in 0..4 {
        app.handle_key_event(shift(KeyCode::Right));
    }
    assert_eq!(app.ui_prefs.sidebar_layout.min_pct, 50);
    assert_eq!(app.ui_prefs.sidebar_layout.max_pct, 50);
    app.handle_key_event(key(KeyCode::Enter));
    assert_eq!(app.ui_prefs.sidebar_layout.min_pct, 10);
    assert_eq!(app.ui_prefs.sidebar_layout.max_pct, 50);
    drain_save_prefs(&mut app);

    // 'r' reset on min_pct restores SIDEBAR_DEFAULT_MIN_PCT (18%)
    app.handle_key_event(key(KeyCode::Char('r')));
    assert_eq!(app.ui_prefs.sidebar_layout.min_pct, SIDEBAR_DEFAULT_MIN_PCT);
    assert_eq!(
        drain_save_prefs(&mut app),
        vec![("sidebar_min_pct".to_string(), "18".to_string())]
    );

    // Row 3: Dynamic max width (currently 50%)
    app.handle_key_event(key(KeyCode::Down));
    // Add a long thread title so content exceeds max_pct and compute_sidebar_width hits max_cols
    app.thread_store.threads[0].title = "x".repeat(140);
    assert_eq!(compute_sidebar_width(&app, 200), 100); // 50% of 200

    app.handle_key_event(shift(KeyCode::Left));
    assert_eq!(app.ui_prefs.sidebar_layout.max_pct, 45);
    assert_eq!(compute_sidebar_width(&app, 200), 90); // 45% of 200
    drain_save_prefs(&mut app);

    // 'r' reset on max_pct restores SIDEBAR_DEFAULT_MAX_PCT (32%)
    app.handle_key_event(key(KeyCode::Char('r')));
    assert_eq!(app.ui_prefs.sidebar_layout.max_pct, SIDEBAR_DEFAULT_MAX_PCT);
    assert_eq!(compute_sidebar_width(&app, 200), 64); // 32% of 200
    drain_save_prefs(&mut app);

    // Step max_pct to 60 then Enter wraps to 10, pulling min_pct down to 10 and saving both
    for _ in 0..6 {
        app.handle_key_event(shift(KeyCode::Right));
    }
    assert_eq!(app.ui_prefs.sidebar_layout.max_pct, 60);
    drain_save_prefs(&mut app);
    app.handle_key_event(key(KeyCode::Enter));
    assert_eq!(app.ui_prefs.sidebar_layout.max_pct, 10);
    assert_eq!(app.ui_prefs.sidebar_layout.min_pct, 10);
    let wrap_saved = drain_save_prefs(&mut app);
    assert!(wrap_saved.contains(&("sidebar_max_pct".to_string(), "10".to_string())));
    assert!(wrap_saved.contains(&("sidebar_min_pct".to_string(), "10".to_string())));

    // Reset min_pct from (min=10, max=10) -> min=18 bumps max=18 and saves both
    app.handle_key_event(key(KeyCode::Up));
    app.handle_key_event(key(KeyCode::Char('r')));
    assert_eq!(app.ui_prefs.sidebar_layout.min_pct, 18);
    assert_eq!(app.ui_prefs.sidebar_layout.max_pct, 18);
    let bump_saved = drain_save_prefs(&mut app);
    assert!(bump_saved.contains(&("sidebar_min_pct".to_string(), "18".to_string())));
    assert!(bump_saved.contains(&("sidebar_max_pct".to_string(), "18".to_string())));

    // Reset max_pct back to 32, then raise min to 40, then reset max_pct -> min lowers to 32
    app.handle_key_event(key(KeyCode::Down));
    app.handle_key_event(key(KeyCode::Char('r')));
    assert_eq!(app.ui_prefs.sidebar_layout.max_pct, 32);
    app.handle_key_event(key(KeyCode::Up));
    for _ in 0..5 {
        app.handle_key_event(shift(KeyCode::Right));
    }
    assert_eq!(app.ui_prefs.sidebar_layout.min_pct, 43);
    assert_eq!(app.ui_prefs.sidebar_layout.max_pct, 43);
    app.handle_key_event(key(KeyCode::Down));
    drain_save_prefs(&mut app);
    app.handle_key_event(key(KeyCode::Char('r')));
    assert_eq!(app.ui_prefs.sidebar_layout.max_pct, 32);
    assert_eq!(app.ui_prefs.sidebar_layout.min_pct, 32);
    let lower_saved = drain_save_prefs(&mut app);
    assert!(lower_saved.contains(&("sidebar_max_pct".to_string(), "32".to_string())));
    assert!(lower_saved.contains(&("sidebar_min_pct".to_string(), "32".to_string())));
}

#[test]
fn left_right_on_non_stepper_rows_does_not_switch_tabs_and_tab_works_everywhere() {
    let mut app = App::new();
    app.open_theme_picker_on_tab(SettingsModalTab::Settings);

    // Row 0 (Composer autocomplete): default footer hint, Left/Right do not switch tabs
    let row0_screen = render_screen(&mut app, 96, 26);
    assert!(
        row0_screen.contains("Tab Switch · ↑/↓ Select · Enter/Space Toggle · Esc/q Close"),
        "{row0_screen}"
    );
    app.handle_key_event(key(KeyCode::Left));
    assert_eq!(
        app.theme_picker().unwrap().active_tab,
        SettingsModalTab::Settings
    );
    app.handle_key_event(key(KeyCode::Right));
    assert_eq!(
        app.theme_picker().unwrap().active_tab,
        SettingsModalTab::Settings
    );

    // Row 1 (Sidebar width mode): Left/Right do not switch tabs
    app.handle_key_event(key(KeyCode::Down));
    let row1_screen = render_screen(&mut app, 96, 26);
    assert!(
        row1_screen.contains("Tab Switch · ↑/↓ Select · Enter/Space Toggle · Esc/q Close"),
        "{row1_screen}"
    );
    app.handle_key_event(key(KeyCode::Left));
    assert_eq!(
        app.theme_picker().unwrap().active_tab,
        SettingsModalTab::Settings
    );
    app.handle_key_event(key(KeyCode::Right));
    assert_eq!(
        app.theme_picker().unwrap().active_tab,
        SettingsModalTab::Settings
    );

    // Row 2 (Dynamic min width stepper): Tab / BackTab / h / l switch tabs across all 3 tabs
    app.handle_key_event(key(KeyCode::Down));
    app.handle_key_event(key(KeyCode::Tab));
    assert_eq!(
        app.theme_picker().unwrap().active_tab,
        SettingsModalTab::Themes
    );
    let themes_screen = render_screen(&mut app, 96, 26);
    assert!(
        themes_screen.contains("Tab Switch · ↑/↓ Preview · Enter Save · Esc/q Revert"),
        "{themes_screen}"
    );
    app.handle_key_event(key(KeyCode::Left));
    assert_eq!(
        app.theme_picker().unwrap().active_tab,
        SettingsModalTab::Themes
    );
    app.handle_key_event(key(KeyCode::Right));
    assert_eq!(
        app.theme_picker().unwrap().active_tab,
        SettingsModalTab::Themes
    );
    app.handle_key_event(key(KeyCode::Tab));
    assert_eq!(
        app.theme_picker().unwrap().active_tab,
        SettingsModalTab::Colors
    );
    app.handle_key_event(key(KeyCode::Tab));
    assert_eq!(
        app.theme_picker().unwrap().active_tab,
        SettingsModalTab::Settings
    );
    app.handle_key_event(key(KeyCode::BackTab));
    assert_eq!(
        app.theme_picker().unwrap().active_tab,
        SettingsModalTab::Colors
    );
    app.handle_key_event(key(KeyCode::Char('h')));
    assert_eq!(
        app.theme_picker().unwrap().active_tab,
        SettingsModalTab::Themes
    );
    app.handle_key_event(key(KeyCode::Char('l')));
    assert_eq!(
        app.theme_picker().unwrap().active_tab,
        SettingsModalTab::Colors
    );
    app.handle_key_event(key(KeyCode::Char('l')));
    assert_eq!(
        app.theme_picker().unwrap().active_tab,
        SettingsModalTab::Settings
    );
}
