use grein_tui::app::{App, FocusedPane};
use grein_tui::render::render_app;
use grein_tui::theme::{ThemePalette, ThemePreset};
use ratatui::backend::TestBackend;
use ratatui::style::{Color, Modifier};
use ratatui::Terminal;

#[test]
fn test_render_app_auto_grows_composer_for_multiline_input() {
    let backend = TestBackend::new(80, 24);
    let mut terminal = Terminal::new(backend).unwrap();
    let mut app = App::new();
    app.composer.input_buffer = "first_line\nsecond_line\nthird_line\nfourth_line".to_string();

    terminal.draw(|f| render_app(f, &app)).unwrap();

    let buf = terminal.backend().buffer();
    let mut rendered = String::new();
    for y in 0..buf.area.height {
        for x in 0..buf.area.width {
            rendered.push_str(buf[(x, y)].symbol());
        }
        rendered.push('\n');
    }

    assert!(
        rendered.contains("first_line")
            && rendered.contains("second_line")
            && rendered.contains("third_line")
            && rendered.contains("fourth_line"),
        "Composer must auto-grow to display all 4 lines of multi-line input_buffer (render.rs:40 render.rs:120 render.rs:200)"
    );
}

#[test]
fn test_render_app_styles_composer_markdown_preserving_raw_delimiters() {
    let backend = TestBackend::new(80, 24);
    let mut terminal = Terminal::new(backend).unwrap();
    let mut app = App::new();
    app.set_focus(FocusedPane::Composer);
    app.ui_prefs.theme_palette = ThemePalette::from_preset(ThemePreset::TokyoNight);
    app.composer.input_buffer = "hi `code` **bold**".to_string();
    app.composer.cursor_position = app.composer.input_buffer.len();

    terminal.draw(|f| render_app(f, &app)).unwrap();

    let buf = terminal.backend().buffer();
    let mut found_backtick_muted = false;
    let mut found_code_fg = false;
    let mut found_bold = false;
    for y in 0..buf.area.height {
        let row_str: String = (0..buf.area.width).map(|x| buf[(x, y)].symbol()).collect();
        if let Some(pos) = row_str.find("hi `code` **bold**") {
            let start_x = row_str[..pos].chars().count() as u16;
            assert_eq!(buf[(start_x, y)].fg, app.ui_prefs.theme_palette.user_text);
            assert_eq!(buf[(start_x + 3, y)].fg, app.ui_prefs.theme_palette.muted);
            found_backtick_muted = true;
            assert_eq!(
                buf[(start_x + 4, y)].fg,
                app.ui_prefs.theme_palette.inline_code
            );
            assert_eq!(
                buf[(start_x + 4, y)].bg,
                app.ui_prefs.theme_palette.panel_bg
            );
            assert_eq!(
                buf[(start_x + 3, y)].bg,
                app.ui_prefs.theme_palette.panel_bg
            );
            found_code_fg = true;
            assert!(buf[(start_x + 12, y)].modifier.contains(Modifier::BOLD));
            found_bold = true;
        }
    }
    assert!(found_backtick_muted && found_code_fg && found_bold);

    let mut chip_overrides = std::collections::BTreeMap::new();
    chip_overrides.insert("inline_code_bg".to_string(), "#292e42".to_string());
    app.ui_prefs.theme_palette = ThemePalette::from_prefs(Some("tokyo-night"), &chip_overrides);
    terminal.draw(|f| render_app(f, &app)).unwrap();
    let chip_buf = terminal.backend().buffer();
    let mut found_chip_bg = false;
    for y in 0..chip_buf.area.height {
        let row_str: String = (0..chip_buf.area.width)
            .map(|x| chip_buf[(x, y)].symbol())
            .collect();
        if let Some(pos) = row_str.find("hi `code` **bold**") {
            let start_x = row_str[..pos].chars().count() as u16;
            assert_eq!(chip_buf[(start_x + 4, y)].bg, Color::Rgb(0x29, 0x2e, 0x42));
            found_chip_bg = true;
        }
    }
    assert!(found_chip_bg);
}
