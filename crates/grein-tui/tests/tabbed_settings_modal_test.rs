use std::collections::BTreeMap;
use std::io;
use std::sync::{Arc, Mutex};

use crossterm::event::{
    Event, KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use grein_tui::app::{App, AppAction, SidebarMode};
use grein_tui::engine_port::{
    AgentProviderInfo, HydratedSession, HydratedThread, PreferencesPort, TuiEngineEvent,
    TuiEnginePort, UserPreferencesSnapshot,
};
use grein_tui::keymap::{KeymapPreset, PRESET_PREF_KEY};
use grein_tui::render::{render_app_mut, SettingsModalHitMap};
use grein_tui::runner::run_with_engine_events_and_services;
use grein_tui::theme::{
    color_swatches_for, ordered_color_fields, SettingsModalTab, ThemePalette, ThemePickerModal,
    ThemePreset, ThemeTone,
};
use grein_tui::{FocusedPane, TuiServices};
use ratatui::backend::TestBackend;
use ratatui::style::Color;
use ratatui::Terminal;
use tokio::sync::mpsc;

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn ctrl(ch: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(ch), KeyModifiers::CONTROL)
}

fn shift(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::SHIFT)
}

fn mouse_left(column: u16, row: u16) -> MouseEvent {
    MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column,
        row,
        modifiers: KeyModifiers::NONE,
    }
}

fn mouse_right(column: u16, row: u16) -> MouseEvent {
    MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Right),
        column,
        row,
        modifiers: KeyModifiers::NONE,
    }
}

fn mouse_scroll(up: bool, column: u16, row: u16) -> MouseEvent {
    MouseEvent {
        kind: if up {
            MouseEventKind::ScrollUp
        } else {
            MouseEventKind::ScrollDown
        },
        column,
        row,
        modifiers: KeyModifiers::NONE,
    }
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

fn sample_providers() -> Vec<AgentProviderInfo> {
    vec![
        AgentProviderInfo {
            id: "alpha".to_string(),
            plugin_id: "p.alpha".to_string(),
            display_name: "Alpha Agent".to_string(),
            kind: "alpha".to_string(),
            available: true,
            executable: Some("/usr/bin/alpha".to_string()),
            is_default: true,
            install_hint: None,
        },
        AgentProviderInfo {
            id: "beta".to_string(),
            plugin_id: "p.beta".to_string(),
            display_name: "Beta Code".to_string(),
            kind: "beta".to_string(),
            available: true,
            executable: Some("/usr/bin/beta".to_string()),
            is_default: false,
            install_hint: None,
        },
    ]
}

#[test]
fn settings_modal_tabs_and_commands_open_expected_tabs() {
    assert_eq!(
        SettingsModalTab::all(),
        &[
            SettingsModalTab::Themes,
            SettingsModalTab::Colors,
            SettingsModalTab::Settings,
        ]
    );
    assert_eq!(SettingsModalTab::Themes.next(), SettingsModalTab::Colors);
    assert_eq!(SettingsModalTab::Colors.next(), SettingsModalTab::Settings);
    assert_eq!(SettingsModalTab::Settings.next(), SettingsModalTab::Themes);
    assert_eq!(SettingsModalTab::Themes.prev(), SettingsModalTab::Settings);
    assert_eq!(SettingsModalTab::Settings.prev(), SettingsModalTab::Colors);
    assert_eq!(SettingsModalTab::Colors.prev(), SettingsModalTab::Themes);

    let mut app = App::new();
    app.execute_sidebar_command("theme");
    assert_eq!(
        app.theme_picker().unwrap().active_tab,
        SettingsModalTab::Themes
    );
    app.handle_key_event(key(KeyCode::Esc));
    assert!(app.theme_picker().is_none());

    app.execute_sidebar_command("colors");
    assert_eq!(
        app.theme_picker().unwrap().active_tab,
        SettingsModalTab::Colors
    );
    app.handle_key_event(key(KeyCode::Esc));

    app.submit_composer_prompt("/:settings");
    assert_eq!(
        app.theme_picker().unwrap().active_tab,
        SettingsModalTab::Settings
    );

    // Left/Right on Settings (non-stepper) do NOT switch tabs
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

    // Keyboard tab switching: Tab/Shift+Tab/BackTab/h/l
    app.handle_key_event(key(KeyCode::Tab));
    assert_eq!(
        app.theme_picker().unwrap().active_tab,
        SettingsModalTab::Themes
    );
    // Left/Right on Themes do NOT switch tabs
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
    app.handle_key_event(shift(KeyCode::BackTab));
    assert_eq!(
        app.theme_picker().unwrap().active_tab,
        SettingsModalTab::Themes
    );
    app.handle_key_event(shift(KeyCode::Tab));
    assert_eq!(
        app.theme_picker().unwrap().active_tab,
        SettingsModalTab::Settings
    );
    app.handle_key_event(key(KeyCode::Char('h')));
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

#[test]
fn palette_registers_colors_and_settings_commands() {
    let specs = grein_tui::app::palette_command_specs();
    assert!(specs.iter().any(|(cmd, _)| *cmd == "theme"));
    assert!(specs.iter().any(|(cmd, _)| *cmd == "colors"));
    assert!(specs.iter().any(|(cmd, _)| *cmd == "settings"));
}

#[test]
fn ordered_color_fields_puts_key_tokens_at_top_and_backwards_compat_new() {
    let fields = ordered_color_fields();
    assert_eq!(fields.len(), 32);
    assert_eq!(fields[0], ("user_text", "User text"));
    assert_eq!(fields[1], ("inline_code", "Inline code (`code`)"));
    assert_eq!(fields[2], ("code_comment", "Code comments"));
    assert_eq!(fields[3], ("inline_code_bg", "Inline code (`code`) bg"));
    assert!(fields.iter().any(|(k, _)| *k == "heading"));
    assert!(fields.iter().any(|(k, _)| *k == "table_header"));
    assert!(fields.iter().any(|(k, _)| *k == "table_border"));

    let modal = ThemePickerModal::new(ThemePreset::Nord, BTreeMap::new());
    assert_eq!(modal.active_tab, SettingsModalTab::Themes);
    assert_eq!(modal.color_selected, 0);
    assert_eq!(modal.color_input, None);
    assert_eq!(modal.color_error, None);
    assert_eq!(modal.settings_selected, 0);
}

#[test]
fn colors_tab_cycle_inline_hex_validation_reset_and_esc_reverts_unsaved_edits() {
    let mut app = App::new();
    app.apply_preferences(&UserPreferencesSnapshot {
        theme: Some("nord".to_string()),
        ..Default::default()
    });
    app.pending_actions.clear();
    let nord_palette = app.ui_prefs.theme_palette.clone();
    let user_swatches = color_swatches_for("user_text", ThemeTone::Dark);
    app.open_theme_picker_on_tab(SettingsModalTab::Colors);

    // First token is user_text; Space cycles swatch from "default" -> swatch[1] as live draft
    app.handle_key_event(key(KeyCode::Char(' ')));
    assert_eq!(
        app.ui_prefs
            .theme_overrides
            .get("user_text")
            .map(String::as_str),
        Some(user_swatches[1])
    );
    assert_eq!(
        app.ui_prefs.theme_palette.user_text,
        ThemePalette::parse_color(user_swatches[1]).unwrap()
    );
    assert!(app.pending_actions.is_empty());

    // 'c' cycles to next swatch[2]
    app.handle_key_event(key(KeyCode::Char('c')));
    assert_eq!(
        app.ui_prefs
            .theme_overrides
            .get("user_text")
            .map(String::as_str),
        Some(user_swatches[2])
    );
    assert!(app.pending_actions.is_empty());

    // Move down to inline_code and open inline color_input via 'e'
    app.handle_key_event(key(KeyCode::Down));
    assert_eq!(app.theme_picker().unwrap().color_selected, 1);
    app.handle_key_event(key(KeyCode::Char('e')));
    assert!(app.theme_picker().unwrap().color_input.is_some());

    // Esc cancels inline input while staying on Colors tab
    app.handle_key_event(key(KeyCode::Esc));
    assert!(app.theme_picker().is_some());
    assert_eq!(
        app.theme_picker().unwrap().active_tab,
        SettingsModalTab::Colors
    );
    assert!(app.theme_picker().unwrap().color_input.is_none());

    // Re-open inline input, clear, enter invalid color -> sets color_error without closing
    app.handle_key_event(key(KeyCode::Char('e')));
    let len = app
        .theme_picker()
        .unwrap()
        .color_input
        .as_ref()
        .unwrap()
        .len();
    for _ in 0..len {
        app.handle_key_event(key(KeyCode::Backspace));
    }
    for ch in "not-a-color".chars() {
        app.handle_key_event(key(KeyCode::Char(ch)));
    }
    app.handle_key_event(key(KeyCode::Enter));
    assert!(app.theme_picker().unwrap().color_input.is_some());
    assert!(app.theme_picker().unwrap().color_error.is_some());
    assert!(app.pending_actions.is_empty());

    // Replace with valid #ff00aa and Enter -> updates live draft & clears input & error
    for _ in 0.."not-a-color".len() {
        app.handle_key_event(key(KeyCode::Backspace));
    }
    for ch in "#ff00aa".chars() {
        app.handle_key_event(key(KeyCode::Char(ch)));
    }
    app.handle_key_event(key(KeyCode::Enter));
    assert!(app.theme_picker().unwrap().color_input.is_none());
    assert!(app.theme_picker().unwrap().color_error.is_none());
    assert_eq!(
        app.ui_prefs
            .theme_overrides
            .get("inline_code")
            .map(String::as_str),
        Some("#ff00aa")
    );
    assert_eq!(
        app.ui_prefs.theme_palette.inline_code,
        Color::Rgb(0xff, 0x00, 0xaa)
    );
    assert!(app.pending_actions.is_empty());

    // Switch to Themes, preview another preset, then Esc -> reverts BOTH preset preview and unsaved Colors edits
    app.handle_key_event(key(KeyCode::BackTab));
    assert_eq!(
        app.theme_picker().unwrap().active_tab,
        SettingsModalTab::Themes
    );
    app.handle_key_event(key(KeyCode::Down));
    assert_ne!(app.ui_prefs.theme_preset, ThemePreset::Nord);
    app.handle_key_event(key(KeyCode::Esc));
    assert!(app.theme_picker().is_none());
    assert_eq!(app.ui_prefs.theme_preset, ThemePreset::Nord);
    assert!(app.ui_prefs.theme_overrides.is_empty());
    assert_eq!(app.ui_prefs.theme_palette, nord_palette);
    assert!(app.pending_actions.is_empty());

    // Re-open Colors, edit inline_code, Enter commits, then re-open and reset via 'r' + Enter
    app.open_theme_picker_on_tab(SettingsModalTab::Colors);
    app.handle_key_event(key(KeyCode::Down));
    app.handle_key_event(key(KeyCode::Char('e')));
    let len2 = app
        .theme_picker()
        .unwrap()
        .color_input
        .as_ref()
        .unwrap()
        .len();
    for _ in 0..len2 {
        app.handle_key_event(key(KeyCode::Backspace));
    }
    for ch in "#ff00aa".chars() {
        app.handle_key_event(key(KeyCode::Char(ch)));
    }
    app.handle_key_event(key(KeyCode::Enter));
    app.handle_key_event(key(KeyCode::Enter));
    assert!(app.theme_picker().is_none());
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::SaveThemeColorOverride {
            token: "inline_code".to_string(),
            value: Some("#ff00aa".to_string()),
        })
    );

    app.open_theme_picker_on_tab(SettingsModalTab::Colors);
    app.handle_key_event(key(KeyCode::Down));
    app.handle_key_event(key(KeyCode::Char('r')));
    assert!(!app.ui_prefs.theme_overrides.contains_key("inline_code"));
    assert!(app.pending_actions.is_empty());
    app.handle_key_event(key(KeyCode::Enter));
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::SaveThemeColorOverride {
            token: "inline_code".to_string(),
            value: None,
        })
    );
}

#[test]
fn settings_tab_toggles_all_preferences_live_and_queues_actions() {
    let mut app = App::new();
    app.set_agent_providers(sample_providers());
    app.open_theme_picker_on_tab(SettingsModalTab::Settings);

    // 0: Composer autocomplete (true -> false)
    assert!(app.composer.composer_autocomplete_enabled);
    app.handle_key_event(key(KeyCode::Enter));
    assert!(!app.composer.composer_autocomplete_enabled);
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::SaveUiPreference {
            key: "composer_autocomplete".to_string(),
            value: "off".to_string(),
        })
    );

    // 1: Sidebar width mode (Dynamic -> Fixed)
    app.handle_key_event(key(KeyCode::Down));
    app.handle_key_event(key(KeyCode::Char(' ')));
    assert_eq!(app.ui_prefs.sidebar_layout.mode, SidebarMode::Fixed);
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::SaveUiPreference {
            key: "sidebar_mode".to_string(),
            value: "fixed".to_string(),
        })
    );

    // 2: Fixed width stepper (skip over to Sidebar overflow marquee at row 3)
    app.handle_key_event(key(KeyCode::Down));
    // 3: Sidebar overflow marquee (true -> false)
    app.handle_key_event(key(KeyCode::Down));
    app.handle_key_event(key(KeyCode::Enter));
    assert!(!app.ui_prefs.sidebar_layout.overflow);
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::SaveUiPreference {
            key: "sidebar_overflow".to_string(),
            value: "off".to_string(),
        })
    );

    // 4: Keymap profile (Auto -> macOS -> Linux -> Auto)
    app.handle_key_event(key(KeyCode::Down));
    app.handle_key_event(key(KeyCode::Enter));
    assert_eq!(app.ui_prefs.keymap.preset, KeymapPreset::MacOs);
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::SaveKeymapProfile {
            profile: Some("macos".to_string()),
        })
    );

    // 5: Interactive zsh for ! commands (false -> true)
    app.handle_key_event(key(KeyCode::Down));
    app.handle_key_event(key(KeyCode::Char(' ')));
    assert!(app.ui_prefs.bang_interactive_shell);
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::SaveBangInteractiveShell { interactive: true })
    );

    // 6: Footer Compact hints checkbox (true -> false)
    app.handle_key_event(key(KeyCode::Down));
    app.handle_key_event(key(KeyCode::Char(' ')));
    assert!(!app.ui_prefs.chrome_visibility.compact_hints);
    assert!(matches!(
        app.pending_actions.pop_front(),
        Some(AppAction::SaveChromeVisibility { prefs }) if !prefs.compact_hints
    ));

    // Jump to last row (Default agent provider: alpha -> beta)
    app.handle_key_event(key(KeyCode::End));
    app.handle_key_event(key(KeyCode::Char(' ')));
    assert_eq!(app.ui_prefs.default_agent_provider.as_deref(), Some("beta"));
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::SaveDefaultAgentProvider {
            provider: "beta".to_string(),
        })
    );

    let mut single_agent_app = App::new();
    single_agent_app.open_theme_picker_on_tab(SettingsModalTab::Settings);
    let screen = render_screen(&mut single_agent_app, 90, 24);
    assert!(screen.contains("Composer autocomplete"), "{screen}");
    assert!(screen.contains("Sidebar width mode"), "{screen}");
    assert!(screen.contains("Dynamic min width"), "{screen}");
    assert!(screen.contains("Dynamic max width"), "{screen}");
    assert!(screen.contains("Sidebar overflow marquee"), "{screen}");
    assert!(screen.contains("Keymap profile"), "{screen}");
    assert!(
        screen.contains("Interactive shell for ! commands"),
        "{screen}"
    );
    assert!(screen.contains("[x] Compact hints"), "{screen}");
    assert!(screen.contains("[ ] Desktop notifications"), "{screen}");
    assert!(screen.contains("[x] Mouse capture"), "{screen}");
    assert!(!screen.contains("Default agent provider"), "{screen}");
    assert_eq!(
        single_agent_app
            .interaction
            .settings_modal_hit_map
            .unwrap()
            .item_count,
        25
    );

    // Colors tab renders top 3 tokens visibly
    single_agent_app.open_theme_picker_on_tab(SettingsModalTab::Colors);
    let colors_screen = render_screen(&mut single_agent_app, 90, 24);
    assert!(colors_screen.contains("User text"), "{colors_screen}");
    assert!(
        colors_screen.contains("Inline code (`code`)"),
        "{colors_screen}"
    );
    assert!(colors_screen.contains("Code comments"), "{colors_screen}");
}

#[test]
fn mouse_navigation_tabs_arrows_right_click_list_click_scroll_and_dismiss() {
    let mut app = App::new();
    app.set_agent_providers(sample_providers());
    app.open_theme_picker();

    let screen = render_screen(&mut app, 90, 26);
    assert!(screen.contains("Themes"), "{screen}");
    assert!(screen.contains("Colors"), "{screen}");
    assert!(screen.contains("Settings"), "{screen}");
    let hit_map: SettingsModalHitMap = app
        .interaction
        .settings_modal_hit_map
        .expect("settings_modal_hit_map should be populated");

    // Left-click next_tab_rect -> Colors
    assert!(app.handle_mouse_event(mouse_left(hit_map.next_tab_rect.x, hit_map.next_tab_rect.y)));
    assert_eq!(
        app.theme_picker().unwrap().active_tab,
        SettingsModalTab::Colors
    );

    // Re-render to refresh hit_map for Colors
    let _ = render_screen(&mut app, 90, 26);
    let hit_map = app.interaction.settings_modal_hit_map.unwrap();

    // Left-click prev_tab_rect -> Themes
    assert!(app.handle_mouse_event(mouse_left(hit_map.prev_tab_rect.x, hit_map.prev_tab_rect.y)));
    assert_eq!(
        app.theme_picker().unwrap().active_tab,
        SettingsModalTab::Themes
    );

    // Left-click Settings tab pill directly
    let settings_rect = hit_map
        .tab_rects
        .iter()
        .find(|(t, _)| *t == SettingsModalTab::Settings)
        .unwrap()
        .1;
    assert!(app.handle_mouse_event(mouse_left(settings_rect.x + 1, settings_rect.y)));
    assert_eq!(
        app.theme_picker().unwrap().active_tab,
        SettingsModalTab::Settings
    );

    // Right-click anywhere inside popup_area -> cycles Settings -> Themes
    assert!(app.handle_mouse_event(mouse_right(
        hit_map.popup_area.x + 2,
        hit_map.popup_area.y + 3
    )));
    assert_eq!(
        app.theme_picker().unwrap().active_tab,
        SettingsModalTab::Themes
    );

    // ScrollDown / ScrollUp inside popup_area moves selection
    assert!(app.handle_mouse_event(mouse_scroll(
        false,
        hit_map.popup_area.x + 2,
        hit_map.popup_area.y + 3
    )));
    assert_eq!(app.theme_picker().unwrap().selected_idx, 1);
    assert!(app.handle_mouse_event(mouse_scroll(
        true,
        hit_map.popup_area.x + 2,
        hit_map.popup_area.y + 3
    )));
    assert_eq!(app.theme_picker().unwrap().selected_idx, 0);

    // Click row 2 in Themes -> previews Nord; click row 2 again -> confirms & closes
    let _ = render_screen(&mut app, 90, 26);
    let hit_map = app.interaction.settings_modal_hit_map.unwrap();
    assert!(app.handle_mouse_event(mouse_left(hit_map.list_area.x + 2, hit_map.list_area.y + 2)));
    assert_eq!(app.ui_prefs.theme_preset, ThemePreset::Nord);
    assert!(app.theme_picker().is_some());
    assert!(app.handle_mouse_event(mouse_left(hit_map.list_area.x + 2, hit_map.list_area.y + 2)));
    assert!(app.theme_picker().is_none());
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::SaveThemePreference {
            theme: "nord".to_string(),
        })
    );

    // Click row in Colors: row 0 is category header, row 1 is user_text, row 2 is inline_code
    app.open_theme_picker_on_tab(SettingsModalTab::Colors);
    let _ = render_screen(&mut app, 90, 26);
    let hit_map = app.interaction.settings_modal_hit_map.unwrap();
    let expected_inline_swatch = color_swatches_for("inline_code", ThemeTone::Dark)[1];
    assert!(app.handle_mouse_event(mouse_left(hit_map.list_area.x + 2, hit_map.list_area.y + 2)));
    assert_eq!(app.theme_picker().unwrap().color_selected, 1);
    assert!(!app.ui_prefs.theme_overrides.contains_key("inline_code"));
    assert!(app.handle_mouse_event(mouse_left(hit_map.list_area.x + 2, hit_map.list_area.y + 2)));
    assert_eq!(
        app.ui_prefs
            .theme_overrides
            .get("inline_code")
            .map(String::as_str),
        Some(expected_inline_swatch)
    );

    // Click row 0 in Settings -> toggles Composer autocomplete
    app.open_theme_picker_on_tab(SettingsModalTab::Settings);
    let _ = render_screen(&mut app, 90, 26);
    let hit_map = app.interaction.settings_modal_hit_map.unwrap();
    assert!(app.composer.composer_autocomplete_enabled);
    assert!(app.handle_mouse_event(mouse_left(hit_map.list_area.x + 2, hit_map.list_area.y)));
    assert!(!app.composer.composer_autocomplete_enabled);

    // Click outside popup_area -> dismisses modal and reverts uncommitted preset preview
    app.open_theme_picker();
    app.handle_key_event(key(KeyCode::Down));
    assert_ne!(app.ui_prefs.theme_preset, ThemePreset::Nord);
    let _ = render_screen(&mut app, 90, 26);
    let hit_map = app.interaction.settings_modal_hit_map.unwrap();
    assert!(hit_map.popup_area.x > 0);
    assert!(app.handle_mouse_event(mouse_left(0, 0)));
    assert!(app.theme_picker().is_none());
    assert_eq!(app.ui_prefs.theme_preset, ThemePreset::Nord);
    assert!(app.interaction.settings_modal_hit_map.is_none());
}

#[test]
fn settings_modal_zero_size_and_narrow_geometry_safety() {
    for (w, h) in [(0u16, 0u16), (12, 4), (36, 10), (80, 14)] {
        for tab in SettingsModalTab::all() {
            let mut app = App::new();
            app.set_agent_providers(sample_providers());
            app.open_theme_picker_on_tab(*tab);
            if *tab == SettingsModalTab::Colors {
                app.modals.settings_mut().unwrap().color_input = Some("#123456".to_string());
                app.modals.settings_mut().unwrap().color_error = Some("err".to_string());
            }
            let _ = render_screen(&mut app, w, h);
            if w == 0 || h == 0 {
                assert!(app.interaction.settings_modal_hit_map.is_none());
            }
        }
    }
}

#[tokio::test]
async fn runner_dispatches_save_theme_color_override_to_engine() {
    type SavedColorCalls = Arc<Mutex<Vec<(String, Option<String>)>>>;

    struct ColorMockEngine {
        saved: SavedColorCalls,
        events_tx: Mutex<Option<mpsc::UnboundedSender<TuiEngineEvent>>>,
    }

    #[async_trait::async_trait]
    impl TuiEnginePort for ColorMockEngine {
        async fn hydrate_session(&self) -> io::Result<HydratedSession> {
            Ok(HydratedSession {
                threads: vec![HydratedThread {
                    id: "t1".to_string(),
                    title: "Root".to_string(),
                    custom_name: None,
                    agent_provider: None,
                    turns: Vec::new(),
                    ..HydratedThread::default()
                }],
                active_thread_id: "t1".to_string(),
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
            let (tx, rx) = mpsc::unbounded_channel();
            *self.events_tx.lock().unwrap() = Some(tx);
            Ok(rx)
        }
        async fn save_theme_color_override(
            &self,
            token: &str,
            value: Option<&str>,
        ) -> io::Result<()> {
            self.saved
                .lock()
                .unwrap()
                .push((token.to_string(), value.map(str::to_string)));
            Ok(())
        }
    }

    let saved = Arc::new(Mutex::new(Vec::new()));
    let engine = Arc::new(ColorMockEngine {
        saved: Arc::clone(&saved),
        events_tx: Mutex::new(None),
    });

    let mut terminal = Terminal::new(TestBackend::new(90, 24)).unwrap();
    let app = App::new();
    let (ev_tx, ev_rx) = mpsc::unbounded_channel();

    ev_tx.send(Event::Key(ctrl('g'))).unwrap();
    ev_tx.send(Event::Key(key(KeyCode::Char(':')))).unwrap();
    for ch in "colors".chars() {
        ev_tx.send(Event::Key(key(KeyCode::Char(ch)))).unwrap();
    }
    ev_tx.send(Event::Key(key(KeyCode::Enter))).unwrap();
    // Space cycles user_text -> swatch[1], Enter commits & closes modal
    ev_tx.send(Event::Key(key(KeyCode::Char(' ')))).unwrap();
    ev_tx.send(Event::Key(key(KeyCode::Enter))).unwrap();
    // Re-open :colors, 'r' resets user_text -> None, Enter commits & closes modal
    ev_tx.send(Event::Key(key(KeyCode::Char(':')))).unwrap();
    for ch in "colors".chars() {
        ev_tx.send(Event::Key(key(KeyCode::Char(ch)))).unwrap();
    }
    ev_tx.send(Event::Key(key(KeyCode::Enter))).unwrap();
    ev_tx.send(Event::Key(key(KeyCode::Char('r')))).unwrap();
    ev_tx.send(Event::Key(key(KeyCode::Enter))).unwrap();
    // Ctrl+C exits runner
    ev_tx.send(Event::Key(ctrl('c'))).unwrap();

    run_with_engine_events_and_services(
        &mut terminal,
        app,
        engine,
        grein_tui::TuiServices::default(),
        ev_rx,
    )
    .await
    .unwrap();

    // Give spawned tasks a brief moment to complete
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    let recorded = saved.lock().unwrap().clone();
    let expected_swatch = color_swatches_for("user_text", ThemeTone::Dark)[1];
    assert_eq!(
        recorded,
        vec![
            ("user_text".to_string(), Some(expected_swatch.to_string())),
            ("user_text".to_string(), None),
        ]
    );
}

#[test]
fn themes_preview_reverts_when_switching_tab_and_preserves_overrides() {
    let mut overrides = BTreeMap::new();
    overrides.insert("user_text".to_string(), "#a6e3a1".to_string());
    let mut app = App::new();
    app.apply_preferences(&UserPreferencesSnapshot {
        theme: Some("nord".to_string()),
        theme_overrides: overrides.clone(),
        ..Default::default()
    });
    let nord_idx = ThemePreset::all()
        .iter()
        .position(|&p| p == ThemePreset::Nord)
        .unwrap();

    // Open Themes tab, preview another preset: active saved overrides must remain applied
    app.open_theme_picker();
    app.handle_key_event(key(KeyCode::Down));
    assert_ne!(app.ui_prefs.theme_preset, ThemePreset::Nord);
    assert_eq!(
        app.ui_prefs.theme_palette.user_text,
        Color::Rgb(0xa6, 0xe3, 0xa1)
    );

    // Switch to Colors tab: uncommitted Themes preview reverts to Nord + saved overrides
    app.handle_key_event(key(KeyCode::Tab));
    let picker = app.theme_picker().unwrap();
    assert_eq!(picker.active_tab, SettingsModalTab::Colors);
    assert_eq!(picker.selected_idx, nord_idx);
    assert_eq!(app.ui_prefs.theme_preset, ThemePreset::Nord);
    assert_eq!(
        app.ui_prefs
            .theme_overrides
            .get("user_text")
            .map(String::as_str),
        Some("#a6e3a1")
    );
    assert_eq!(
        app.ui_prefs.theme_palette,
        ThemePalette::from_prefs(Some("nord"), &overrides)
    );

    // Esc from Colors closes cleanly without reverting theme or emitting "Theme preview cancelled"
    app.handle_key_event(key(KeyCode::Esc));
    assert!(app.theme_picker().is_none());
    assert_eq!(app.ui_prefs.theme_preset, ThemePreset::Nord);
    assert_eq!(app.interaction.status_notice, None);

    // Esc from Themes WITHOUT previewing another preset also closes silently without "Theme preview cancelled"
    app.open_theme_picker();
    app.handle_key_event(key(KeyCode::Esc));
    assert!(app.theme_picker().is_none());
    assert_eq!(app.interaction.status_notice, None);

    // Esc from Themes WITH an uncommitted preview reverts and emits "Theme preview cancelled"
    app.open_theme_picker();
    app.handle_key_event(key(KeyCode::Down));
    assert_ne!(app.ui_prefs.theme_preset, ThemePreset::Nord);
    app.handle_key_event(key(KeyCode::Esc));
    assert!(app.theme_picker().is_none());
    assert_eq!(app.ui_prefs.theme_preset, ThemePreset::Nord);
    assert_eq!(
        app.interaction.status_notice.as_deref(),
        Some("Theme preview cancelled")
    );
}

#[test]
fn mouse_scroll_and_row_click_while_editing_color_input_do_not_apply_draft_to_other_token() {
    let mut app = App::new();
    app.open_theme_picker_on_tab(SettingsModalTab::Colors);
    let _ = render_screen(&mut app, 90, 26);

    // Open inline color_input on token 0 (user_text) via 'e' and type a draft
    app.handle_key_event(key(KeyCode::Char('e')));
    let _ = render_screen(&mut app, 90, 26);
    let hit_map = app.interaction.settings_modal_hit_map.unwrap();
    let existing_len = app
        .theme_picker()
        .unwrap()
        .color_input
        .as_ref()
        .unwrap()
        .len();
    for _ in 0..existing_len {
        app.handle_key_event(key(KeyCode::Backspace));
    }
    for ch in "#112233".chars() {
        app.handle_key_event(key(KeyCode::Char(ch)));
    }
    app.pending_actions.clear();

    // Mouse wheel scroll inside modal must be ignored while color_input is open
    assert!(app.handle_mouse_event(mouse_scroll(
        false,
        hit_map.popup_area.x + 2,
        hit_map.popup_area.y + 3
    )));
    {
        let picker = app.theme_picker().unwrap();
        assert_eq!(picker.color_selected, 0);
        assert_eq!(picker.color_input.as_deref(), Some("#112233"));
    }

    // Left-clicking the same row (visual row 1 = user_text) while editing must NOT cycle swatch
    assert!(app.handle_mouse_event(mouse_left(hit_map.list_area.x + 2, hit_map.list_area.y + 1)));
    assert!(app.ui_prefs.theme_overrides.is_empty());
    assert!(app.pending_actions.is_empty());
    assert_eq!(
        app.theme_picker().unwrap().color_input.as_deref(),
        Some("#112233")
    );

    // Left-clicking visual row 2 (inline_code) cancels token A's draft before selecting token 1
    assert!(app.handle_mouse_event(mouse_left(hit_map.list_area.x + 2, hit_map.list_area.y + 2)));
    {
        let picker = app.theme_picker().unwrap();
        assert_eq!(picker.color_selected, 1);
        assert_eq!(picker.color_input, None);
        assert_eq!(picker.color_error, None);
    }
    assert!(app.ui_prefs.theme_overrides.is_empty());
    assert!(app.pending_actions.is_empty());
}

#[tokio::test]
async fn runner_dispatches_preferences_through_preferences_port() {
    #[derive(Default)]
    struct RecordedPrefs {
        themes: Mutex<Vec<String>>,
        colors: Mutex<Vec<(String, Option<String>)>>,
        keybinds_saved: Mutex<Vec<(String, String)>>,
        keybinds_removed: Mutex<Vec<String>>,
        ui_prefs: Mutex<Vec<(String, String)>>,
        engine_calls: Mutex<Vec<&'static str>>,
    }

    struct SpyPrefs(Arc<RecordedPrefs>);

    #[async_trait::async_trait]
    impl PreferencesPort for SpyPrefs {
        async fn load_preferences(&self) -> io::Result<UserPreferencesSnapshot> {
            Ok(UserPreferencesSnapshot::default())
        }
        async fn save_theme_preference(&self, theme: &str) -> io::Result<()> {
            self.0.themes.lock().unwrap().push(theme.to_string());
            Ok(())
        }
        async fn save_theme_color_override(
            &self,
            token: &str,
            value: Option<&str>,
        ) -> io::Result<()> {
            self.0
                .colors
                .lock()
                .unwrap()
                .push((token.to_string(), value.map(str::to_string)));
            Ok(())
        }
        async fn save_keybinding_preference(&self, action: &str, binding: &str) -> io::Result<()> {
            self.0
                .keybinds_saved
                .lock()
                .unwrap()
                .push((action.to_string(), binding.to_string()));
            Ok(())
        }
        async fn remove_keybinding_preference(&self, action: &str) -> io::Result<()> {
            self.0
                .keybinds_removed
                .lock()
                .unwrap()
                .push(action.to_string());
            Ok(())
        }
        async fn save_ui_pref(&self, key: &str, value: &str) -> io::Result<()> {
            self.0
                .ui_prefs
                .lock()
                .unwrap()
                .push((key.to_string(), value.to_string()));
            Ok(())
        }
    }

    struct SpyEngine {
        recorded: Arc<RecordedPrefs>,
        events_tx: Mutex<Option<mpsc::UnboundedSender<TuiEngineEvent>>>,
    }

    #[async_trait::async_trait]
    impl TuiEnginePort for SpyEngine {
        async fn hydrate_session(&self) -> io::Result<HydratedSession> {
            Ok(HydratedSession {
                threads: vec![HydratedThread {
                    id: "t1".to_string(),
                    title: "Root".to_string(),
                    custom_name: None,
                    agent_provider: None,
                    turns: Vec::new(),
                    ..HydratedThread::default()
                }],
                active_thread_id: "t1".to_string(),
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
            let (tx, rx) = mpsc::unbounded_channel();
            *self.events_tx.lock().unwrap() = Some(tx);
            Ok(rx)
        }
        async fn save_theme_preference(&self, _theme: &str) -> io::Result<()> {
            self.recorded.engine_calls.lock().unwrap().push("theme");
            Ok(())
        }
        async fn save_theme_color_override(
            &self,
            _token: &str,
            _value: Option<&str>,
        ) -> io::Result<()> {
            self.recorded.engine_calls.lock().unwrap().push("color");
            Ok(())
        }
        async fn save_keybinding_preference(
            &self,
            _action: &str,
            _binding: &str,
        ) -> io::Result<()> {
            self.recorded.engine_calls.lock().unwrap().push("bind");
            Ok(())
        }
        async fn remove_keybinding_preference(&self, _action: &str) -> io::Result<()> {
            self.recorded.engine_calls.lock().unwrap().push("unbind");
            Ok(())
        }
        async fn save_ui_preference(&self, _key: &str, _value: &str) -> io::Result<()> {
            self.recorded.engine_calls.lock().unwrap().push("ui");
            Ok(())
        }
    }

    let recorded = Arc::new(RecordedPrefs::default());
    let engine = Arc::new(SpyEngine {
        recorded: Arc::clone(&recorded),
        events_tx: Mutex::new(None),
    });
    let services =
        TuiServices::default().with_preferences(Arc::new(SpyPrefs(Arc::clone(&recorded))));

    let mut terminal = Terminal::new(TestBackend::new(90, 24)).unwrap();
    let mut app = App::new();
    app.pending_actions
        .push_back(AppAction::SaveThemePreference {
            theme: "nord".to_string(),
        });
    app.pending_actions
        .push_back(AppAction::SaveThemeColorOverride {
            token: "user_text".to_string(),
            value: Some("#a6e3a1".to_string()),
        });
    app.pending_actions
        .push_back(AppAction::SaveKeybindingPreference {
            action: PRESET_PREF_KEY.to_string(),
            binding: "macos".to_string(),
        });
    app.pending_actions
        .push_back(AppAction::RemoveKeybindingPreference {
            action: "quit".to_string(),
        });
    app.pending_actions.push_back(AppAction::SaveUiPreference {
        key: "composer_autocomplete".to_string(),
        value: "off".to_string(),
    });

    let (ev_tx, ev_rx) = mpsc::unbounded_channel();
    ev_tx.send(Event::Key(ctrl('g'))).unwrap();
    ev_tx.send(Event::Key(ctrl('c'))).unwrap();

    run_with_engine_events_and_services(&mut terminal, app, engine, services, ev_rx)
        .await
        .unwrap();

    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert_eq!(recorded.themes.lock().unwrap().as_slice(), &["nord"]);
    assert_eq!(
        recorded.colors.lock().unwrap().as_slice(),
        &[("user_text".to_string(), Some("#a6e3a1".to_string()))]
    );
    assert_eq!(
        recorded.keybinds_saved.lock().unwrap().as_slice(),
        &[(PRESET_PREF_KEY.to_string(), "macos".to_string())]
    );
    assert_eq!(
        recorded.keybinds_removed.lock().unwrap().as_slice(),
        &["quit"]
    );
    assert_eq!(
        recorded.ui_prefs.lock().unwrap().as_slice(),
        &[("composer_autocomplete".to_string(), "off".to_string())]
    );
    assert!(
        recorded.engine_calls.lock().unwrap().is_empty(),
        "engine preference methods should not be called directly when PreferencesPort is wired"
    );
}

#[test]
fn composer_slash_autocomplete_suggests_colors_and_settings() {
    let mut app = App::new();
    app.set_focus(FocusedPane::Composer);

    for ch in "/:col".chars() {
        app.handle_key_event(key(KeyCode::Char(ch)));
    }
    let col_matches: Vec<String> = app
        .composer
        .composer_completion
        .as_ref()
        .map(|c| c.matches.iter().map(|m| m.full_text.clone()).collect())
        .unwrap_or_default();
    assert!(
        col_matches.iter().any(|m| m == "/:colors"),
        "expected /:colors in {col_matches:?}"
    );

    app.handle_key_event(ctrl('u'));
    for ch in "/:set".chars() {
        app.handle_key_event(key(KeyCode::Char(ch)));
    }
    let set_matches: Vec<String> = app
        .composer
        .composer_completion
        .as_ref()
        .map(|c| c.matches.iter().map(|m| m.full_text.clone()).collect())
        .unwrap_or_default();
    assert!(
        set_matches.iter().any(|m| m == "/:settings"),
        "expected /:settings in {set_matches:?}"
    );
}

#[test]
fn settings_colors_tab_persists_heading_table_header_and_table_border_overrides() {
    let mut app = App::new();
    app.apply_preferences(&UserPreferencesSnapshot {
        theme: Some("nord".to_string()),
        ..Default::default()
    });
    app.open_theme_picker_on_tab(SettingsModalTab::Colors);

    let fields = ordered_color_fields();
    let expected_heading = color_swatches_for("heading", ThemeTone::Dark)[1];
    let expected_table_header = color_swatches_for("table_header", ThemeTone::Dark)[1];
    let expected_table_border = color_swatches_for("table_border", ThemeTone::Dark)[1];
    for (token, expected_val) in [
        ("heading", expected_heading),
        ("table_header", expected_table_header),
        ("table_border", expected_table_border),
    ] {
        let target_idx = fields
            .iter()
            .position(|(k, _)| *k == token)
            .unwrap_or_else(|| panic!("missing token {token}"));
        app.modals.settings_mut().unwrap().color_selected = target_idx;
        app.pending_actions.clear();
        app.handle_key_event(key(KeyCode::Char(' ')));
        assert_eq!(
            app.ui_prefs.theme_overrides.get(token).map(String::as_str),
            Some(expected_val)
        );
        assert!(app.pending_actions.is_empty());
    }
    assert_eq!(
        app.ui_prefs.theme_palette.heading,
        ThemePalette::parse_color(expected_heading).unwrap()
    );
    assert_eq!(
        app.ui_prefs.theme_palette.table_header,
        ThemePalette::parse_color(expected_table_header).unwrap()
    );
    assert_eq!(
        app.ui_prefs.theme_palette.table_border,
        ThemePalette::parse_color(expected_table_border).unwrap()
    );
    app.handle_key_event(key(KeyCode::Enter));
    let committed: Vec<AppAction> = app.pending_actions.drain(..).collect();
    assert_eq!(committed.len(), 3);
    assert!(committed.contains(&AppAction::SaveThemeColorOverride {
        token: "heading".to_string(),
        value: Some(expected_heading.to_string()),
    }));
    assert!(committed.contains(&AppAction::SaveThemeColorOverride {
        token: "table_header".to_string(),
        value: Some(expected_table_header.to_string()),
    }));
    assert!(committed.contains(&AppAction::SaveThemeColorOverride {
        token: "table_border".to_string(),
        value: Some(expected_table_border.to_string()),
    }));
}

#[test]
fn settings_keyboard_transitions_invalidate_hit_map_before_redraw() {
    let mut app = App::new();
    app.open_theme_picker_on_tab(SettingsModalTab::Themes);
    let _ = render_screen(&mut app, 90, 26);
    assert!(app.interaction.settings_modal_hit_map.is_some());

    // Keyboard tab switch invalidates stale hit map
    app.handle_key_event(key(KeyCode::Tab));
    assert_eq!(
        app.theme_picker().unwrap().active_tab,
        SettingsModalTab::Colors
    );
    assert!(app.interaction.settings_modal_hit_map.is_none());

    // Re-render and verify keyboard scroll invalidates hit map
    let _ = render_screen(&mut app, 90, 26);
    assert!(app.interaction.settings_modal_hit_map.is_some());
    app.handle_key_event(key(KeyCode::Down));
    assert!(app.interaction.settings_modal_hit_map.is_none());

    // Re-render, open color input via 'e', re-render, and verify Esc cancel invalidates hit map
    let _ = render_screen(&mut app, 90, 26);
    app.handle_key_event(key(KeyCode::Char('e')));
    assert!(app.theme_picker().unwrap().color_input.is_some());

    let _ = render_screen(&mut app, 90, 26);
    assert!(app.interaction.settings_modal_hit_map.is_some());
    app.handle_key_event(key(KeyCode::Esc));
    assert!(app.theme_picker().unwrap().color_input.is_none());
    assert!(app.interaction.settings_modal_hit_map.is_none());
}
