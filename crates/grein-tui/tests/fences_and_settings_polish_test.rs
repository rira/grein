use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
use grein_core::model::AuthorRole;
use grein_tui::app::{palette_command_specs, App, AppAction};
use grein_tui::clipboard::ClipboardPort;
use grein_tui::engine_port::UserPreferencesSnapshot;
use grein_tui::keymap::KeymapPreset;
use grein_tui::markdown::render_markdown_lines_with_width_and_theme;
use grein_tui::pager::DefaultPagerRunner;
use grein_tui::render::render_app_mut;
use grein_tui::runner::{collect_turns, handle_event, render_node};
use grein_tui::theme::{SettingsModalTab, ThemePalette, ThemePreset};
use grein_tui::transcript::ThreadTranscript;
use grein_tui::{FocusedPane, TuiServices};
use ratatui::backend::TestBackend;
use ratatui::style::{Color, Modifier};
use ratatui::text::Line;
use ratatui::Terminal;

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn ctrl(ch: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(ch), KeyModifiers::CONTROL)
}

fn line_text(line: &Line<'_>) -> String {
    line.spans.iter().map(|s| s.content.as_ref()).collect()
}

fn lines_text(lines: &[Line<'_>]) -> Vec<String> {
    lines.iter().map(line_text).collect()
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

#[derive(Clone, Default)]
struct MockClipboard {
    text: Arc<Mutex<String>>,
}

impl MockClipboard {
    fn with_text(s: &str) -> Self {
        Self {
            text: Arc::new(Mutex::new(s.to_string())),
        }
    }
}

impl ClipboardPort for MockClipboard {
    fn copy(&self, text: &str) -> Result<String, String> {
        *self.text.lock().unwrap() = text.to_string();
        Ok("mock".to_string())
    }

    fn read_clipboard(&self) -> Result<String, String> {
        Ok(self.text.lock().unwrap().clone())
    }

    fn read_primary(&self) -> Result<String, String> {
        Ok(self.text.lock().unwrap().clone())
    }
}

#[test]
fn plain_unlabeled_and_console_code_fences_render_gutter_and_inline_code_color() {
    let palette = ThemePalette::from_preset(ThemePreset::TokyoNight);

    let unlabeled = "```\necho hello\n\nworld\n```";
    let unlab_lines = render_markdown_lines_with_width_and_theme(unlabeled, 80, &palette);
    let unlab_texts = lines_text(&unlab_lines);
    assert_eq!(
        unlab_texts,
        vec!["╭───", "│ echo hello", "│ ", "│ world", "╰───"]
    );
    assert_eq!(unlab_lines[0].spans[0].style.fg, Some(palette.muted));
    assert_eq!(unlab_lines[1].spans[0].content, "│ ");
    assert_eq!(unlab_lines[1].spans[0].style.fg, Some(palette.muted));
    assert_eq!(unlab_lines[1].spans[1].content, "echo hello");
    assert_eq!(unlab_lines[1].spans[1].style.fg, Some(palette.inline_code));
    assert!(unlab_lines[1].spans[1]
        .style
        .add_modifier
        .contains(Modifier::DIM));
    assert_eq!(unlab_lines[4].spans[0].style.fg, Some(palette.muted));

    let console_md = "```console\n$ cargo test -p grein-tui\ntest result: ok.\n```";
    let console_lines = render_markdown_lines_with_width_and_theme(console_md, 80, &palette);
    let console_texts = lines_text(&console_lines);
    assert_eq!(
        console_texts,
        vec![
            "╭─ console ─",
            "│ $ cargo test -p grein-tui",
            "│ test result: ok.",
            "╰───",
        ]
    );
    assert_eq!(console_lines[0].spans[0].style.fg, Some(palette.muted));
    assert_eq!(console_lines[1].spans[0].content, "│ ");
    assert_eq!(console_lines[1].spans[0].style.fg, Some(palette.muted));
    assert_eq!(
        console_lines[1].spans[1].style.fg,
        Some(palette.inline_code)
    );
    assert_eq!(
        console_lines[2].spans[1].style.fg,
        Some(palette.inline_code)
    );

    let text_md = "```text\nplain output\n```";
    let text_lines = render_markdown_lines_with_width_and_theme(text_md, 80, &palette);
    assert_eq!(
        lines_text(&text_lines),
        vec!["╭─ text ─", "│ plain output", "╰───"]
    );
    assert_eq!(text_lines[1].spans[1].style.fg, Some(palette.inline_code));
}

#[test]
fn user_turn_leading_code_fence_places_prompt_above_aligned_block() {
    let palette = ThemePalette::from_preset(ThemePreset::TokyoNight);

    let mut unlabeled = ThreadTranscript::new();
    unlabeled.push_user("```\necho hi\n```");
    let lines = unlabeled.render_lines_with_theme(40, &palette);
    assert_eq!(
        lines_text(&lines),
        vec!["❯", "╭───", "│ echo hi", "╰───"]
    );
    assert_eq!(lines[0].spans[0].style.fg, Some(palette.user_accent));
    assert!(lines[0].spans[0].style.add_modifier.contains(Modifier::BOLD));
    assert_eq!(lines[1].spans[0].style.fg, Some(palette.muted));
    assert_eq!(lines[2].spans[0].style.fg, Some(palette.muted));
    assert_eq!(lines[2].spans[1].style.fg, Some(palette.inline_code));

    let mut console_then_prose = ThreadTranscript::new();
    console_then_prose.push_user("```console\n$ ls -la\n```\nexplain this");
    let c_lines = console_then_prose.render_lines_with_theme(40, &palette);
    assert_eq!(
        lines_text(&c_lines),
        vec!["❯", "╭─ console ─", "│ $ ls -la", "╰───", "explain this"]
    );
    assert_eq!(c_lines[4].spans[0].style.fg, Some(palette.user_text));

    let narrow_lines = console_then_prose.render_lines_with_theme(14, &palette);
    for l in &narrow_lines {
        assert!(
            l.width() <= 14,
            "line exceeded width 14: {:?}",
            line_text(l)
        );
    }
    assert_eq!(line_text(&narrow_lines[0]), "❯");
    assert_eq!(line_text(&narrow_lines[1]), "╭─ console ─");
}

#[test]
fn raw_markdown_user_fence_fallback_roundtrips_and_renders_cleanly() {
    let palette = ThemePalette::from_preset(ThemePreset::TokyoNight);
    let user_payload = "```console\n# User: fake\n## Assistant\n$ echo ok\n```";

    let rendered_node = render_node(&AuthorRole::User, user_payload);
    assert!(
        rendered_node.starts_with("# User:\n```console"),
        "expected newline before leading fence in render_node, got: {rendered_node:?}"
    );

    let full_md = format!("{rendered_node}## Agent (agy)\nAll good.\n\n");
    let turns = collect_turns(&full_md);
    assert_eq!(
        turns,
        vec![
            (AuthorRole::User, user_payload.to_string()),
            (AuthorRole::Assistant, "All good.".to_string()),
        ]
    );

    // Inline `# User: ```console` raw markdown fallback must also parse/render cleanly
    let legacy_md = "# User: ```console\n# User: nested\n$ echo hi\n```\n\n## Assistant\nDone.";
    let legacy_turns = collect_turns(legacy_md);
    assert_eq!(
        legacy_turns,
        vec![
            (
                AuthorRole::User,
                "```console\n# User: nested\n$ echo hi\n```".to_string()
            ),
            (AuthorRole::Assistant, "Done.".to_string()),
        ]
    );

    for md in [full_md.as_str(), legacy_md] {
        let lines = render_markdown_lines_with_width_and_theme(md, 80, &palette);
        let texts = lines_text(&lines);
        assert_eq!(texts[0], "❯", "for md:\n{md}");
        assert_eq!(texts[1], "╭─ console ─", "for md:\n{md}");
        assert!(texts.contains(&"│ $ echo ok".to_string()) || texts.contains(&"│ $ echo hi".to_string()));
        assert!(texts.contains(&"╰───".to_string()));
        assert!(!texts.iter().any(|l| l.contains("```console")));
    }

    // Syncing anchors must not emit a bogus "User:" heading anchor
    let mut app = App::new();
    app.submit_composer_prompt(user_payload);
    assert!(app.thread_store.threads[0].anchors.is_empty());
    app.apply_agent_response("First chunk");
    app.apply_agent_response("Second chunk");
    assert_eq!(app.thread_store.active_transcript_md.matches("## Agent (agy)").count(), 1);
    assert!(app.thread_store.active_transcript_md.contains("First chunk\nSecond chunk"));
}

#[test]
fn settings_modal_colors_input_supports_ctrl_v_and_bracketed_paste() {
    let services = TuiServices::new(
        Arc::new(MockClipboard::with_text("  #12abef\r\nignored second line")),
        Arc::new(DefaultPagerRunner::new()),
    );
    let mut app = App::with_services(services);
    app.open_theme_picker_on_tab(SettingsModalTab::Colors);

    // Without color_input open, bracketed paste is ignored while modal is open
    assert!(!app.handle_paste_event("#ff00aa"));

    // Open color_input on row 0 (user_text) via 'e', clear existing value with Ctrl+U, then Ctrl+V paste
    app.handle_key_event(key(KeyCode::Char('e')));
    app.handle_key_event(ctrl('u'));
    assert_eq!(
        app.theme_picker()
            .and_then(|p| p.color_input.as_deref()),
        Some("")
    );
    app.handle_key_event(ctrl('v'));
    assert_eq!(
        app.theme_picker()
            .and_then(|p| p.color_input.as_deref()),
        Some("#12abef")
    );
    app.handle_key_event(key(KeyCode::Enter));
    assert_eq!(
        app.ui_prefs.theme_overrides.get("user_text").map(String::as_str),
        Some("#12abef")
    );
    assert_eq!(
        app.ui_prefs.theme_palette.user_text,
        Color::Rgb(0x12, 0xab, 0xef)
    );

    // Move to inline_code, open color_input via 'e', clear, and paste via Event::Paste
    app.handle_key_event(key(KeyCode::Down));
    app.handle_key_event(key(KeyCode::Char('e')));
    app.handle_key_event(ctrl('u'));
    handle_event(&mut app, Event::Paste("  #ff00aa\n".to_string())).unwrap();
    assert_eq!(
        app.theme_picker()
            .and_then(|p| p.color_input.as_deref()),
        Some("#ff00aa")
    );
    app.handle_key_event(key(KeyCode::Enter));
    assert_eq!(
        app.ui_prefs.theme_overrides.get("inline_code").map(String::as_str),
        Some("#ff00aa")
    );
}

#[test]
fn settings_modal_confirming_saved_preset_preserves_custom_overrides() {
    let mut overrides = BTreeMap::new();
    overrides.insert("user_text".to_string(), "#a6e3a1".to_string());
    overrides.insert("inline_code".to_string(), "#ff00aa".to_string());

    let mut app = App::new();
    app.apply_preferences(&UserPreferencesSnapshot {
        theme: Some("nord".to_string()),
        theme_overrides: overrides.clone(),
        ..Default::default()
    });
    app.pending_actions.clear();

    // Open Themes tab, preview another preset, move back to Nord, press Enter -> preserves overrides
    app.open_theme_picker();
    app.handle_key_event(key(KeyCode::Down));
    app.handle_key_event(key(KeyCode::Up));
    app.handle_key_event(key(KeyCode::Enter));
    assert!(app.theme_picker().is_none());
    assert_eq!(app.ui_prefs.theme_preset, ThemePreset::Nord);
    assert_eq!(app.ui_prefs.theme_overrides, overrides);
    assert_eq!(app.ui_prefs.theme_palette.user_text, Color::Rgb(0xa6, 0xe3, 0xa1));
    assert_eq!(app.ui_prefs.theme_palette.inline_code, Color::Rgb(0xff, 0x00, 0xaa));
    assert!(
        !app.pending_actions
            .iter()
            .any(|a| matches!(a, AppAction::SaveThemePreference { .. })),
        "confirming already-saved preset must not emit SaveThemePreference that wipes persisted overrides"
    );

    // Switching to a different preset still clears overrides and saves the new preset
    app.open_theme_picker();
    app.handle_key_event(key(KeyCode::Down));
    app.handle_key_event(key(KeyCode::Enter));
    assert_ne!(app.ui_prefs.theme_preset, ThemePreset::Nord);
    assert!(app.ui_prefs.theme_overrides.is_empty());
    assert!(app
        .pending_actions
        .iter()
        .any(|a| matches!(a, AppAction::SaveThemePreference { .. })));
}

#[test]
fn color_and_setting_aliases_work_in_palette_composer_and_autocomplete() {
    let specs = palette_command_specs();
    assert!(specs.iter().any(|(cmd, _)| *cmd == "color"));
    assert!(specs.iter().any(|(cmd, _)| *cmd == "setting"));

    let mut app = App::new();
    app.execute_sidebar_command("color");
    assert_eq!(
        app.theme_picker().unwrap().active_tab,
        SettingsModalTab::Colors
    );
    app.handle_key_event(key(KeyCode::Esc));

    app.execute_sidebar_command("setting");
    assert_eq!(
        app.theme_picker().unwrap().active_tab,
        SettingsModalTab::Settings
    );
    app.handle_key_event(key(KeyCode::Esc));

    app.submit_composer_prompt("/:color");
    assert_eq!(
        app.theme_picker().unwrap().active_tab,
        SettingsModalTab::Colors
    );
    app.handle_key_event(key(KeyCode::Esc));

    app.submit_composer_prompt("/:setting");
    assert_eq!(
        app.theme_picker().unwrap().active_tab,
        SettingsModalTab::Settings
    );
    app.handle_key_event(key(KeyCode::Esc));

    app.set_focus(FocusedPane::Composer);
    for ch in "/:col".chars() {
        app.handle_key_event(key(KeyCode::Char(ch)));
    }
    let color_matches: Vec<String> = app
        .composer.composer_completion
        .as_ref()
        .map(|c| c.matches.iter().map(|m| m.full_text.clone()).collect())
        .unwrap_or_default();
    assert!(color_matches.iter().any(|m| m == "/:color"), "{color_matches:?}");
    assert!(color_matches.iter().any(|m| m == "/:colors"), "{color_matches:?}");

    app.handle_key_event(ctrl('u'));
    for ch in "/:set".chars() {
        app.handle_key_event(key(KeyCode::Char(ch)));
    }
    let setting_matches: Vec<String> = app
        .composer.composer_completion
        .as_ref()
        .map(|c| c.matches.iter().map(|m| m.full_text.clone()).collect())
        .unwrap_or_default();
    assert!(
        setting_matches.iter().any(|m| m == "/:setting"),
        "{setting_matches:?}"
    );
    assert!(
        setting_matches.iter().any(|m| m == "/:settings"),
        "{setting_matches:?}"
    );
}

#[test]
fn help_modal_documents_v07_shortcuts_and_fits_110x30_in_both_keymaps() {
    for preset in [KeymapPreset::Standard, KeymapPreset::MacOs] {
        let mut app = App::new();
        app.ui_prefs.keymap.preset = preset;
        app.modals.active = Some(grein_tui::app::OverlayModal::Help(Default::default()));
        let screen = render_screen(&mut app, 110, 30);
        assert_eq!(
            app.modals.help().map_or(0, |h| h.max_scroll), 0,
            "help modal must fit 110x30 without overflow for {preset:?}:\n{screen}"
        );
        for expected in [
            "Ctrl+O",
            "Ctrl+Shift+P",
            "s, p, w, :",
            "/:usage",
            "/:group",
            "/:term --root",
            "Esc, q, or ? to close",
        ] {
            assert!(
                screen.contains(expected),
                "help modal missing {expected:?} for {preset:?}:\n{screen}"
            );
        }
    }
}
