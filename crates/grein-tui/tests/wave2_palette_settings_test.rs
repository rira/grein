use std::collections::{BTreeMap, BTreeSet};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use grein_core::ThreadKind;
use grein_tui::app::{App, AppAction, ThreadItem};
use grein_tui::engine_port::{PlanEntry, PlanEntryStatus, ThreadMeta, UserPreferencesSnapshot};
use grein_tui::render::render_app_mut;
use grein_tui::runner::draw_frame_mut;
use grein_tui::theme::{
    color_row_token_index, color_swatches_for, color_token_visual_row, color_total_visual_rows,
    ordered_color_fields, SettingsModalTab, ThemePalette, ThemePreset, ThemeTone,
};
use ratatui::backend::TestBackend;
use ratatui::style::{Color, Modifier};
use ratatui::Terminal;

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn mouse_left(column: u16, row: u16) -> MouseEvent {
    MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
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

fn xterm256_to_rgb(idx: u8) -> (u8, u8, u8) {
    const CUBE: [u8; 6] = [0, 95, 135, 175, 215, 255];
    match idx {
        16..=231 => {
            let n = idx - 16;
            let r = CUBE[(n / 36) as usize];
            let g = CUBE[((n % 36) / 6) as usize];
            let b = CUBE[(n % 6) as usize];
            (r, g, b)
        }
        232..=255 => {
            let v = 8 + 10 * (idx - 232);
            (v, v, v)
        }
        _ => panic!("unexpected xterm256 non-cube/non-gray index {idx}"),
    }
}

fn color_rgb(color: Color) -> (u8, u8, u8) {
    match color {
        Color::Rgb(r, g, b) => (r, g, b),
        Color::Indexed(idx) => xterm256_to_rgb(idx),
        other => panic!("Expected Rgb or Indexed(16..=255), got {other:?}"),
    }
}

fn relative_luminance(color: Color) -> f64 {
    let (r, g, b) = color_rgb(color);
    let ch = |c: u8| {
        let v = f64::from(c) / 255.0;
        if v <= 0.03928 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * ch(r) + 0.7152 * ch(g) + 0.0722 * ch(b)
}

fn contrast_ratio(a: Color, b: Color) -> f64 {
    let la = relative_luminance(a);
    let lb = relative_luminance(b);
    let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}

fn is_16color_or_reset(color: Color) -> bool {
    !matches!(color, Color::Rgb(..) | Color::Indexed(..))
}

#[test]
fn ansi_preset_uses_only_16color_or_reset_and_eliminates_invisible_pairs() {
    let ansi = ThemePalette::from_preset(ThemePreset::Ansi);
    for (name, _) in ordered_color_fields() {
        let c = ansi.color_for_field(name).unwrap();
        assert!(
            is_16color_or_reset(c),
            "Ansi token '{name}' must be 16-color or Reset, got {c:?}"
        );
    }

    assert_eq!(ansi.ghost_text, Color::DarkGray);
    assert_eq!(ansi.inline_code_bg, Color::Reset);
    assert_ne!(
        ansi.inline_code,
        Color::White,
        "Ansi inline_code must avoid Color::White on Reset for light-terminal readability"
    );
    assert_ne!(ansi.inline_code, Color::Black);
    assert_ne!(ansi.inline_code, ansi.inline_code_bg);
    assert_ne!(ansi.inline_code, ansi.heading);
    assert_ne!(ansi.inline_code, ansi.accent);
    assert_ne!(ansi.inline_code, ansi.warning);

    // No 1.0:1 fg/bg collisions on selection or pills
    assert_ne!(ansi.selection_fg, ansi.selection_bg);
    assert_ne!(ansi.selection_bar, ansi.selection_bg);
    assert_ne!(ansi.muted, ansi.selection_bg);
    assert_ne!(ansi.code_comment, ansi.selection_bg);
    assert_ne!(ansi.accent, ansi.selection_bg);
    assert_ne!(ansi.warning, ansi.selection_bg);
    assert_ne!(ansi.error, ansi.selection_bg);
    assert_ne!(ansi.success, ansi.selection_bg);
    assert_ne!(ansi.pill_write_fg, ansi.pill_write_bg);
    assert_ne!(ansi.pill_manage_fg, ansi.pill_manage_bg);
}

#[test]
fn all_15_rgb_presets_meet_wcag_aa_in_truecolor_and_256color_modes() {
    let primary_fgs = [
        "text",
        "user_text",
        "inline_code",
        "muted",
        "accent",
        "accent_secondary",
        "user_accent",
        "heading",
        "table_header",
        "success",
        "warning",
        "error",
        "dirty",
        "diff_add",
        "diff_del",
        "diff_hunk",
    ];
    let surfaces = ["bg", "panel_bg", "status_bar_bg"];

    for &preset in ThemePreset::all() {
        if preset == ThemePreset::Ansi {
            continue;
        }
        let base = ThemePalette::from_preset(preset);
        for truecolor in [true, false] {
            let p = base.adapt_for_color_support(truecolor);
            let mode = if truecolor { "truecolor" } else { "256-color" };

            for fg_name in primary_fgs {
                let fg = p.color_for_field(fg_name).unwrap();
                for bg_name in surfaces {
                    let bg = p.color_for_field(bg_name).unwrap();
                    let cr = contrast_ratio(fg, bg);
                    assert!(
                        cr >= 4.5,
                        "{preset:?} ({mode}) CR({fg_name}, {bg_name}) = {cr:.2} < 4.5"
                    );
                }
            }

            for fg_name in ["selection_fg", "accent", "warning", "error", "success"] {
                let fg = p.color_for_field(fg_name).unwrap();
                let cr = contrast_ratio(fg, p.selection_bg);
                assert!(
                    cr >= 4.5,
                    "{preset:?} ({mode}) CR({fg_name}, selection_bg) = {cr:.2} < 4.5"
                );
            }

            let cr_sel_muted = contrast_ratio(p.muted, p.selection_bg);
            assert!(
                cr_sel_muted >= 3.0,
                "{preset:?} ({mode}) CR(muted, selection_bg) = {cr_sel_muted:.2} < 3.0"
            );

            let cr_write = contrast_ratio(p.pill_write_fg, p.pill_write_bg);
            assert!(
                cr_write >= 4.5,
                "{preset:?} ({mode}) CR(pill_write_fg, pill_write_bg) = {cr_write:.2} < 4.5"
            );
            let cr_manage = contrast_ratio(p.pill_manage_fg, p.pill_manage_bg);
            assert!(
                cr_manage >= 4.5,
                "{preset:?} ({mode}) CR(pill_manage_fg, pill_manage_bg) = {cr_manage:.2} < 4.5"
            );
            assert_eq!(
                p.inline_code_bg,
                Color::Reset,
                "{preset:?} ({mode}) inline_code_bg must default to Color::Reset"
            );
            if p.inline_code_bg != Color::Reset {
                let cr_code = contrast_ratio(p.inline_code, p.inline_code_bg);
                assert!(
                    cr_code >= 4.5,
                    "{preset:?} ({mode}) CR(inline_code, inline_code_bg) = {cr_code:.2} < 4.5"
                );
            }

            let cr_comment = contrast_ratio(p.code_comment, p.panel_bg);
            assert!(
                cr_comment >= 3.0,
                "{preset:?} ({mode}) CR(code_comment, panel_bg) = {cr_comment:.2} < 3.0"
            );

            let cr_border_focused = contrast_ratio(p.border_focused, p.panel_bg);
            assert!(
                cr_border_focused >= 3.0,
                "{preset:?} ({mode}) CR(border_focused, panel_bg) = {cr_border_focused:.2} < 3.0"
            );
            let cr_border_unfocused = contrast_ratio(p.border_unfocused, p.panel_bg);
            assert!(
                cr_border_unfocused >= 1.6,
                "{preset:?} ({mode}) CR(border_unfocused, panel_bg) = {cr_border_unfocused:.2} < 1.6"
            );
            let cr_sel_bar = contrast_ratio(p.selection_bar, p.selection_bg);
            assert!(
                cr_sel_bar >= 3.0,
                "{preset:?} ({mode}) CR(selection_bar, selection_bg) = {cr_sel_bar:.2} < 3.0"
            );

            assert_ne!(
                p.heading, p.accent,
                "{preset:?} ({mode}) heading must be distinct from accent"
            );
            assert_ne!(
                p.code_comment, p.muted,
                "{preset:?} ({mode}) code_comment must be distinct from muted"
            );
            assert_ne!(
                p.ghost_text, p.muted,
                "{preset:?} ({mode}) ghost_text must be distinct from muted"
            );
            assert_ne!(
                p.border_focused, p.border_unfocused,
                "{preset:?} ({mode}) border_focused must be distinct from border_unfocused"
            );
        }
    }
}

#[test]
fn warning_reserved_for_caution_and_non_caution_sites_use_accent_or_secondary() {
    let mut app = App::new();
    app.thread_store.active_thread_id = "a1".to_string();
    app.thread_store.threads = vec![
        ThreadItem {
            id: "g1".to_string(),
            title: "Group".to_string(),
            custom_name: None,
            anchors: Vec::new(),
        },
        ThreadItem {
            id: "a1".to_string(),
            title: "Worker".to_string(),
            custom_name: None,
            anchors: Vec::new(),
        },
    ];
    app.thread_store.thread_meta.insert(
        "g1".to_string(),
        ThreadMeta {
            thread_id: "g1".to_string(),
            kind: ThreadKind::Group,
            ..ThreadMeta::default()
        },
    );
    app.thread_store.thread_meta.insert(
        "a1".to_string(),
        ThreadMeta {
            thread_id: "a1".to_string(),
            parent_thread_id: Some("g1".to_string()),
            kind: ThreadKind::Agent,
            ..ThreadMeta::default()
        },
    );
    app.thread_store
        .thread_statuses
        .insert("a1".to_string(), "streaming".to_string());
    app.thread_store.thread_plans.insert(
        "a1".to_string(),
        vec![PlanEntry {
            content: "Running step".to_string(),
            status: PlanEntryStatus::InProgress,
            priority: None,
        }],
    );
    app.thread_store.thread_agent_meta.insert(
        "a1".to_string(),
        (Some("Sonnet".to_string()), Some("Plan".to_string()), None),
    );
    app.sync_anchors();

    let mut term = Terminal::new(TestBackend::new(120, 28)).unwrap();
    draw_frame_mut(&mut term, &mut app).unwrap();
    let theme = &app.ui_prefs.theme_palette;
    let buf = term.backend().buffer();

    // No cell outside explicit caution indicators (none present here) should use theme.warning
    let mut warning_cells = Vec::new();
    for y in 0..buf.area.height {
        for x in 0..buf.area.width {
            if buf[(x, y)].fg == theme.warning {
                warning_cells.push((x, y, buf[(x, y)].symbol().to_string()));
            }
        }
    }
    assert!(
        warning_cells.is_empty(),
        "Expected zero warning-colored cells during normal streaming/plan/mode rendering, found: {warning_cells:?}"
    );
}

#[test]
fn split_and_group_pane_titles_have_high_contrast_when_unfocused_and_distinct_when_focused() {
    let mut app = App::new();
    app.thread_store.active_thread_id = "a1".to_string();
    app.thread_store.threads = vec![
        ThreadItem {
            id: "g1".to_string(),
            title: "Alpha Group".to_string(),
            custom_name: None,
            anchors: Vec::new(),
        },
        ThreadItem {
            id: "a1".to_string(),
            title: "Agent One".to_string(),
            custom_name: Some("One".to_string()),
            anchors: Vec::new(),
        },
        ThreadItem {
            id: "a2".to_string(),
            title: "Agent Two".to_string(),
            custom_name: Some("Two".to_string()),
            anchors: Vec::new(),
        },
    ];
    app.thread_store.thread_meta.insert(
        "g1".to_string(),
        ThreadMeta {
            thread_id: "g1".to_string(),
            kind: ThreadKind::Group,
            ..ThreadMeta::default()
        },
    );
    app.thread_store.thread_meta.insert(
        "a1".to_string(),
        ThreadMeta {
            thread_id: "a1".to_string(),
            parent_thread_id: Some("g1".to_string()),
            kind: ThreadKind::Agent,
            ..ThreadMeta::default()
        },
    );
    app.thread_store.thread_meta.insert(
        "a2".to_string(),
        ThreadMeta {
            thread_id: "a2".to_string(),
            parent_thread_id: Some("g1".to_string()),
            kind: ThreadKind::Agent,
            ..ThreadMeta::default()
        },
    );
    app.sync_anchors();
    app.execute_sidebar_command(":pin a2 1");
    app.request_activate_thread("a1", true);

    let mut term = Terminal::new(TestBackend::new(120, 28)).unwrap();
    draw_frame_mut(&mut term, &mut app).unwrap();

    let theme = app.ui_prefs.theme_palette.clone();
    let left_hit = app
        .split
        .hit_for_slot(grein_tui::split::SlotId::Slot1)
        .unwrap()
        .clone();
    let right_hit = app
        .split
        .hit_for_slot(grein_tui::split::SlotId::Slot2)
        .unwrap()
        .clone();
    assert!(!left_hit.is_focused);
    assert!(right_hit.is_focused);

    let left_top_y = left_hit.outer_rect.y;
    let left_row: String = (left_hit.outer_rect.x
        ..left_hit.outer_rect.x + left_hit.outer_rect.width)
        .map(|x| term.backend().buffer()[(x, left_top_y)].symbol())
        .collect();
    let two_col = left_row
        .find("[Two]")
        .expect("unfocused pinned agent title") as u16;
    let two_cell = &term.backend().buffer()[(left_hit.outer_rect.x + two_col, left_top_y)];
    assert_ne!(
        two_cell.fg, theme.border_unfocused,
        "Unfocused agent title must not inherit dim border_unfocused"
    );
    assert!(
        contrast_ratio(two_cell.fg, theme.panel_bg) >= 4.5,
        "Unfocused agent title must meet >= 4.5:1 contrast"
    );

    let right_top_y = right_hit.outer_rect.y;
    let right_row: String = (right_hit.outer_rect.x
        ..right_hit.outer_rect.x + right_hit.outer_rect.width)
        .map(|x| term.backend().buffer()[(x, right_top_y)].symbol())
        .collect();
    let one_col = right_row.find("[One]").expect("focused agent title") as u16;
    let one_cell = &term.backend().buffer()[(right_hit.outer_rect.x + one_col, right_top_y)];
    assert_eq!(one_cell.fg, theme.text);
    assert!(one_cell.modifier.contains(Modifier::BOLD));

    // Also verify Group Overview title contrast when tree is focused (unfocused group pane) vs group focused
    app.execute_sidebar_command(":unpin a2");
    app.request_activate_thread("g1", true);
    draw_frame_mut(&mut term, &mut app).unwrap();
    let buf_group_focused = term.backend().buffer();
    let top_row_focused: String = (0..120)
        .map(|x| buf_group_focused[(x, 0)].symbol())
        .collect();
    let grp_col_f = top_row_focused
        .find("Group Overview")
        .expect("focused group overview title") as u16;
    assert_eq!(buf_group_focused[(grp_col_f, 0)].fg, theme.text);
    assert!(buf_group_focused[(grp_col_f, 0)]
        .modifier
        .contains(Modifier::BOLD));

    app.set_focus(grein_tui::app::FocusedPane::Tree);
    draw_frame_mut(&mut term, &mut app).unwrap();
    let buf_group_unfocused = term.backend().buffer();
    let top_row_unfocused: String = (0..120)
        .map(|x| buf_group_unfocused[(x, 0)].symbol())
        .collect();
    let grp_col_u = top_row_unfocused
        .find("Group Overview")
        .expect("unfocused group overview title") as u16;
    assert_ne!(
        buf_group_unfocused[(grp_col_u, 0)].fg,
        theme.border_unfocused
    );
    assert!(contrast_ratio(buf_group_unfocused[(grp_col_u, 0)].fg, theme.panel_bg) >= 4.5);
}

#[test]
fn role_and_tone_aware_swatches_differ_by_category_and_tone() {
    let dark_bg = color_swatches_for("bg", ThemeTone::Dark);
    let light_bg = color_swatches_for("bg", ThemeTone::Light);
    let term_bg = color_swatches_for("bg", ThemeTone::Terminal);
    assert_eq!(dark_bg[0], "default");
    assert_eq!(light_bg[0], "default");
    assert_eq!(term_bg[0], "default");
    assert_ne!(dark_bg, light_bg);
    assert_ne!(dark_bg, term_bg);

    let dark_text = color_swatches_for("text", ThemeTone::Dark);
    let dark_accent = color_swatches_for("accent", ThemeTone::Dark);
    let dark_error = color_swatches_for("error", ThemeTone::Dark);
    assert_ne!(dark_bg, dark_text);
    assert_ne!(dark_text, dark_accent);
    assert_ne!(dark_bg, dark_error);

    for (key, _) in ordered_color_fields() {
        for tone in [ThemeTone::Dark, ThemeTone::Light, ThemeTone::Terminal] {
            let sw = color_swatches_for(key, tone);
            assert!(
                sw.len() >= 4,
                "Expected curated swatches for {key} ({tone:?})"
            );
            assert_eq!(sw[0], "default");
            for &entry in &sw[1..] {
                assert!(
                    ThemePalette::parse_color(entry).is_some(),
                    "Invalid swatch '{entry}' for {key} ({tone:?})"
                );
            }
        }
    }
}

#[test]
fn colors_tab_renders_grouped_categories_k_of_32_framed_swatches_and_aligns_hits() {
    let mut app = App::new();
    app.open_theme_picker_on_tab(SettingsModalTab::Colors);
    let screen = render_screen(&mut app, 90, 26);

    assert!(screen.contains("Syntax & Markdown"), "{screen}");
    assert!(screen.contains("[1/32]"), "{screen}");
    assert!(screen.contains("[██]"), "{screen}");

    // Category row mapping invariants
    assert_eq!(color_row_token_index(0), None);
    assert_eq!(color_row_token_index(1), Some(0));
    assert_eq!(color_token_visual_row(0), 1);
    assert_eq!(color_total_visual_rows(), 37);

    let mut mapped_tokens = BTreeSet::new();
    for vr in 0..color_total_visual_rows() {
        if let Some(ti) = color_row_token_index(vr) {
            assert_eq!(color_token_visual_row(ti), vr);
            assert!(mapped_tokens.insert(ti));
        }
    }
    assert_eq!(mapped_tokens.len(), 32);

    // Clicking header row 0 must be a no-op; clicking row 2 selects token 1 (inline_code)
    let hit_map = app.interaction.settings_modal_hit_map.unwrap();
    assert_eq!(hit_map.item_count, 37);
    assert!(app.handle_mouse_event(mouse_left(hit_map.list_area.x + 2, hit_map.list_area.y)));
    assert_eq!(app.theme_picker().unwrap().color_selected, 0);

    assert!(app.handle_mouse_event(mouse_left(hit_map.list_area.x + 2, hit_map.list_area.y + 2)));
    assert_eq!(app.theme_picker().unwrap().color_selected, 1);

    let screen_after = render_screen(&mut app, 90, 26);
    assert!(screen_after.contains("[2/32]"), "{screen_after}");
}

#[test]
fn colors_tab_is_transactional_live_preview_with_enter_commit_and_esc_revert() {
    let mut initial_overrides = BTreeMap::new();
    initial_overrides.insert("accent".to_string(), "#112233".to_string());
    let mut app = App::new();
    app.apply_preferences(&UserPreferencesSnapshot {
        theme: Some("nord".to_string()),
        theme_overrides: initial_overrides.clone(),
        ..Default::default()
    });
    app.pending_actions.clear();
    let original_palette = app.ui_prefs.theme_palette.clone();

    app.open_theme_picker_on_tab(SettingsModalTab::Colors);

    // 1. Swatch cycling (Right / Left / Space) updates live palette immediately without saving
    app.handle_key_event(key(KeyCode::Right));
    let expected_first = color_swatches_for("user_text", ThemeTone::Dark)[1];
    assert_eq!(
        app.ui_prefs
            .theme_overrides
            .get("user_text")
            .map(String::as_str),
        Some(expected_first)
    );
    assert_eq!(
        app.ui_prefs.theme_palette.user_text,
        ThemePalette::parse_color(expected_first).unwrap()
    );
    assert!(
        app.pending_actions.is_empty(),
        "Swatch cycling must not emit SaveThemeColorOverride before Enter commit"
    );

    // Left wraps/reverts back to default
    app.handle_key_event(key(KeyCode::Left));
    assert!(!app.ui_prefs.theme_overrides.contains_key("user_text"));
    assert_eq!(app.ui_prefs.theme_palette, original_palette);

    // 2. 'e' opens hex input, Enter commits hex to draft only
    app.handle_key_event(key(KeyCode::Char('e')));
    assert!(app.theme_picker().unwrap().color_input.is_some());
    let cur_len = app
        .theme_picker()
        .unwrap()
        .color_input
        .as_ref()
        .unwrap()
        .len();
    for _ in 0..cur_len {
        app.handle_key_event(key(KeyCode::Backspace));
    }
    for ch in "#44aa88".chars() {
        app.handle_key_event(key(KeyCode::Char(ch)));
    }
    app.handle_key_event(key(KeyCode::Enter));
    assert!(app.theme_picker().unwrap().color_input.is_none());
    assert_eq!(
        app.ui_prefs
            .theme_overrides
            .get("user_text")
            .map(String::as_str),
        Some("#44aa88")
    );
    assert_eq!(
        app.ui_prefs.theme_palette.user_text,
        Color::Rgb(0x44, 0xaa, 0x88)
    );
    assert!(app.pending_actions.is_empty());

    // 3. Esc reverts ALL unsaved color edits back to original_overrides
    app.handle_key_event(key(KeyCode::Esc));
    assert!(app.theme_picker().is_none());
    assert_eq!(app.ui_prefs.theme_overrides, initial_overrides);
    assert_eq!(app.ui_prefs.theme_palette, original_palette);
    assert!(app.pending_actions.is_empty());

    // 4. Re-open, cycle swatch + reset pre-existing override, then Enter commits diff & closes
    app.open_theme_picker_on_tab(SettingsModalTab::Colors);
    app.handle_key_event(key(KeyCode::Char(' '))); // user_text -> swatch[1]
    let accent_idx = ordered_color_fields()
        .iter()
        .position(|(k, _)| *k == "accent")
        .unwrap();
    app.modals.settings_mut().unwrap().color_selected = accent_idx;
    app.handle_key_event(key(KeyCode::Char('r'))); // remove pre-existing accent override
    assert!(app.pending_actions.is_empty());

    app.handle_key_event(key(KeyCode::Enter));
    assert!(app.theme_picker().is_none());
    let actions: Vec<AppAction> = app.pending_actions.drain(..).collect();
    assert!(actions.contains(&AppAction::SaveThemeColorOverride {
        token: "user_text".to_string(),
        value: Some(expected_first.to_string()),
    }));
    assert!(actions.contains(&AppAction::SaveThemeColorOverride {
        token: "accent".to_string(),
        value: None,
    }));
    assert_eq!(actions.len(), 2);
}

#[test]
fn colors_tab_draft_preserved_when_switching_tabs_through_themes_and_hit_map_invalidated() {
    let mut app = App::new();
    app.open_theme_picker_on_tab(SettingsModalTab::Colors);

    // Modify user_text in Colors tab
    app.handle_key_event(key(KeyCode::Right));
    let expected_first = color_swatches_for("user_text", ThemeTone::Dark)[1];
    assert_eq!(
        app.ui_prefs
            .theme_overrides
            .get("user_text")
            .map(String::as_str),
        Some(expected_first)
    );
    let draft_palette_color = app.ui_prefs.theme_palette.user_text;

    // Switch Colors -> Settings -> Themes (preview another preset) -> Colors
    app.handle_key_event(key(KeyCode::Tab));
    assert_eq!(
        app.theme_picker().unwrap().active_tab,
        SettingsModalTab::Settings
    );
    app.handle_key_event(key(KeyCode::Tab));
    assert_eq!(
        app.theme_picker().unwrap().active_tab,
        SettingsModalTab::Themes
    );
    app.handle_key_event(key(KeyCode::Down));
    app.handle_key_event(key(KeyCode::Tab));
    assert_eq!(
        app.theme_picker().unwrap().active_tab,
        SettingsModalTab::Colors
    );

    // Draft override and palette color must be preserved while Themes preview was reverted
    assert_eq!(app.ui_prefs.theme_preset, ThemePreset::TokyoNight);
    assert_eq!(
        app.ui_prefs
            .theme_overrides
            .get("user_text")
            .map(String::as_str),
        Some(expected_first)
    );
    assert_eq!(app.ui_prefs.theme_palette.user_text, draft_palette_color);

    // Render to populate hit_map, then verify mouse wheel & Settings row click invalidate hit_map
    let _ = render_screen(&mut app, 90, 26);
    let hit_map = app
        .interaction
        .settings_modal_hit_map
        .expect("populated hit map");
    assert!(app.handle_mouse_event(MouseEvent {
        kind: MouseEventKind::ScrollDown,
        column: hit_map.popup_area.x + 2,
        row: hit_map.popup_area.y + 2,
        modifiers: KeyModifiers::NONE,
    }));
    assert!(app.interaction.settings_modal_hit_map.is_none());

    app.handle_key_event(key(KeyCode::Tab));
    assert_eq!(
        app.theme_picker().unwrap().active_tab,
        SettingsModalTab::Settings
    );
    let _ = render_screen(&mut app, 90, 26);
    let hit_map2 = app
        .interaction
        .settings_modal_hit_map
        .expect("repopulated hit map");
    assert!(app.handle_mouse_event(mouse_left(hit_map2.list_area.x + 2, hit_map2.list_area.y)));
    assert!(app.interaction.settings_modal_hit_map.is_none());
}
