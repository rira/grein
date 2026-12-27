use std::time::{Duration, Instant};

use grein_core::ThreadKind;
use grein_tui::app::render_cache::{StatusNotice, StatusNoticeKind, DEFAULT_TOAST_TTL};
use grein_tui::app::{App, FocusedPane, SidebarMode, SidebarView, ThreadItem};
use grein_tui::engine_port::{ThreadMeta, WorktreeEntry};
use grein_tui::keymap::{BindableAction, KeymapPreset};
use grein_tui::render::{
    compute_sidebar_width, render_app_mut, render_app_mut_with_color_support,
    render_with_color_support,
};
use grein_tui::selection::{PaneSelection, SelectionPane};
use grein_tui::split::{SlotAssignment, SplitLayout};
use grein_tui::theme::{rgb_to_xterm256, SettingsModalTab, ThemePalette, ThemePreset};
use ratatui::backend::TestBackend;
use ratatui::style::Color;
use ratatui::Terminal;

fn render_screen_256(app: &App, width: u16, height: u16) -> (String, Vec<Color>) {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    terminal
        .draw(|f| render_with_color_support(f, app, false))
        .unwrap();
    let buf = terminal.backend().buffer();
    let mut text = String::new();
    let mut rgb_cells = Vec::new();
    for y in 0..buf.area.height {
        for x in 0..buf.area.width {
            let cell = &buf[(x, y)];
            text.push_str(cell.symbol());
            if matches!(cell.fg, Color::Rgb(..)) {
                rgb_cells.push(cell.fg);
            }
            if matches!(cell.bg, Color::Rgb(..)) {
                rgb_cells.push(cell.bg);
            }
        }
        text.push('\n');
    }
    (text, rgb_cells)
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

fn status_row(app: &mut App, width: u16, height: u16) -> (String, Vec<Color>) {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    terminal.draw(|f| render_app_mut(f, app)).unwrap();
    let buf = terminal.backend().buffer();
    let y = height - 1;
    let mut row = String::new();
    let mut fgs = Vec::new();
    for x in 0..width {
        row.push_str(buf[(x, y)].symbol());
        fgs.push(buf[(x, y)].fg);
    }
    (row, fgs)
}

#[test]
fn perceptual_256color_nudging_keeps_distinct_tokens_and_adapts_settings_swatches() {
    // Redmean perceptual weighting prioritizes green accuracy over raw Euclidean RGB:
    // For (111, 134, 123):
    // - unweighted RGB^2 to gray 243 (118,118,118) = 7^2 + 16^2 + 5^2 = 330
    // - unweighted RGB^2 to gray 244 (128,128,128) = 17^2 + 6^2 + 5^2 = 350 (unweighted picks 243)
    // - redmean weighted distance favors green=134 closeness to 128 (dg=6 vs 16) and picks 244
    assert_eq!(rgb_to_xterm256(111, 134, 123), 244);

    // Every preset adapts cleanly without collisions across key semantic pairs
    for &preset in ThemePreset::all() {
        let palette = ThemePalette::from_preset(preset);
        let adapted = palette.adapt_for_color_support(false);
        if preset == ThemePreset::Ansi {
            assert_eq!(adapted, palette);
            continue;
        }
        assert_ne!(
            adapted.selection_bg, adapted.status_bar_bg,
            "Preset {preset:?} selection_bg collided with status_bar_bg"
        );
        assert_ne!(
            adapted.status_bar_bg, adapted.panel_bg,
            "Preset {preset:?} status_bar_bg collided with panel_bg"
        );
        assert_ne!(
            adapted.selection_bg, adapted.panel_bg,
            "Preset {preset:?} selection_bg collided with panel_bg"
        );
        assert_ne!(
            adapted.text, adapted.muted,
            "Preset {preset:?} text collided with muted"
        );
        assert_ne!(
            adapted.text, adapted.inline_code,
            "Preset {preset:?} text collided with inline_code"
        );
    }

    // Settings modal (Themes and Colors tabs) must emit zero Color::Rgb cells when truecolor is off
    for tab in [SettingsModalTab::Themes, SettingsModalTab::Colors] {
        let mut app = App::new();
        app.open_theme_picker_on_tab(tab);
        let (screen, rgb_cells) = render_screen_256(&app, 90, 24);
        assert!(screen.contains("Appearance & Settings"), "{screen}");
        assert!(
            rgb_cells.is_empty(),
            "256-color fallback on {tab:?} emitted Color::Rgb cells: {rgb_cells:?}"
        );
    }
}

#[test]
fn help_modal_auto_generates_os_aware_keybinds_aligns_scroll_and_keybinds_cmd() {
    // 1. OS-aware formatting in Help modal: MacOs shows Opt+ and Cmd+C; Standard shows Alt+ and Ctrl+Shift+C
    let mut app = App::new();
    app.ui_prefs.keymap.set_preset(KeymapPreset::MacOs);
    app.modals.active = Some(grein_tui::app::OverlayModal::Help(Default::default()));
    let mac_screen = render_screen(&mut app, 110, 30);
    assert_eq!(app.modals.help().unwrap().max_scroll, 0, "{mac_screen}");
    assert!(
        mac_screen.contains("Opt+P"),
        "MacOs help should format Alt as Opt:\n{mac_screen}"
    );
    assert!(
        mac_screen.contains("Cmd+C"),
        "MacOs help should show Cmd+C:\n{mac_screen}"
    );
    assert!(
        mac_screen.contains("Esc, q, or ? to close"),
        "Help footer must not advertise Enter to close:\n{mac_screen}"
    );
    assert!(
        !mac_screen.contains("Enter to close"),
        "Help footer must omit Enter to close:\n{mac_screen}"
    );

    app.ui_prefs.keymap.set_preset(KeymapPreset::Standard);
    let std_screen = render_screen(&mut app, 110, 30);
    assert_eq!(app.modals.help().unwrap().max_scroll, 0, "{std_screen}");
    assert!(
        std_screen.contains("Alt+P"),
        "Standard help should format Alt+P:\n{std_screen}"
    );

    // 2. Binding an action without default chords (e.g. NewAgent -> F2) dynamically appears in Help
    app.ui_prefs
        .keymap
        .bind(BindableAction::NewAgent, "f2")
        .unwrap();
    let custom_screen = render_screen(&mut app, 110, 30);
    assert!(
        custom_screen.contains("F2") && custom_screen.contains("Create new root agent thread"),
        "Custom bound action must auto-appear in Help:\n{custom_screen}"
    );
    app.ui_prefs.keymap.unbind(BindableAction::NewAgent);

    // 3. Narrow Help viewport wraps lines and help_max_scroll reaches the very last line cleanly
    app.modals.active = Some(grein_tui::app::OverlayModal::Help(Default::default()));
    let _ = render_screen(&mut app, 46, 14);
    let max_s = app.modals.help().unwrap().max_scroll;
    assert!(max_s > 0, "Narrow 46x14 Help modal must scroll");
    app.modals.help_mut().unwrap().scroll_offset = max_s;
    let bottom_screen = render_screen(&mut app, 46, 14);
    assert!(
        bottom_screen.contains("/:quit"),
        "Scrolling to help_max_scroll ({max_s}) must reveal final Help entry:\n{bottom_screen}"
    );

    // 4. :keybinds opens Help pre-filtered; :keybinds <query> pre-fills query; :keybinds custom keeps summary
    app.modals.active = None;
    app.execute_sidebar_command("keybinds");
    assert!(app.is_help_active(), ":keybinds must open Help modal");
    assert!(
        !app.modals.help().unwrap().filter_input.buffer.is_empty(),
        ":keybinds must pre-filter Help to keybindings"
    );
    let keybinds_screen = render_screen(&mut app, 110, 30);
    assert!(
        keybinds_screen.contains("Keybindings & Commands ("),
        "{keybinds_screen}"
    );
    assert!(keybinds_screen.contains("Ctrl+G"), "{keybinds_screen}");

    app.modals.active = None;
    app.execute_sidebar_command("keybinds split");
    assert!(app.is_help_active());
    assert_eq!(app.modals.help().unwrap().filter_input.buffer, "split");

    app.modals.active = None;
    app.execute_sidebar_command("keybinds custom");
    assert!(!app.is_help_active());
    assert_eq!(
        app.interaction.status_notice.as_deref(),
        Some("No custom keybindings; defaults active")
    );
}

#[test]
fn typed_status_notice_narrow_mouse_off_dynamic_hints_and_unicode_truncation() {
    let mut app = App::new();
    let theme = app.ui_prefs.theme_palette.clone();

    // 1. Typed StatusNotice controls styling without string sniffing
    app.set_typed_notice(
        StatusNoticeKind::Error,
        "Custom oops without magic words",
        None,
    );
    assert_eq!(
        app.status_notice(),
        Some(StatusNotice {
            kind: StatusNoticeKind::Error,
            text: "Custom oops without magic words".to_string(),
            expires_at: None,
        })
    );
    // Error notice takes precedence over selection hint
    app.interaction.pane_selection = Some(PaneSelection {
        pane: SelectionPane::Transcript,
        thread_id: Some("trunk".to_string()),
        anchor: (0, 0),
        focus: (0, 3),
        dragging: false,
        drag_moved: true,
        press_pos: None,
        cell_cols: None,
        selected_text: Some("abc".to_string()),
    });
    let (err_row, err_fgs) = status_row(&mut app, 100, 20);
    assert!(
        err_row.contains("Custom oops without magic words"),
        "{err_row}"
    );
    assert!(!err_row.contains("Selection active"), "{err_row}");
    let err_idx = err_row.find("Custom oops").unwrap();
    let err_col = err_row[..err_idx].chars().count();
    assert_eq!(err_fgs[err_col], theme.error);

    // Positive toast without "✓ " still renders in theme.success
    app.interaction.pane_selection = None;
    app.set_positive_toast("Saved preference");
    let (ok_row, ok_fgs) = status_row(&mut app, 100, 20);
    let ok_idx = ok_row.find("Saved preference").unwrap();
    let ok_col = ok_row[..ok_idx].chars().count();
    assert_eq!(ok_fgs[ok_col], theme.success);
    assert!(app.expire_toast_if_needed(Instant::now() + DEFAULT_TOAST_TTL + Duration::from_secs(1)));
    assert_eq!(app.status_notice(), None);
    assert_eq!(app.interaction.status_notice, None);

    // 2. Narrow-screen mouse:off (C-g m) warning preserved over split/subagents telemetry
    app.ui_prefs.mouse_capture = false;
    app.split
        .pin_with_assignment(
            "trunk",
            SlotAssignment {
                layout: SplitLayout::TwoEqual,
                pin_slot: 0,
                stage_slot: 1,
            },
        )
        .unwrap();
    let (narrow_row, _) = status_row(&mut app, 54, 20);
    assert!(
        narrow_row.contains("mouse:off (C-g m)"),
        "Narrow 54-col bar must preserve mouse:off (C-g m):\n{narrow_row}"
    );
    app.ui_prefs.mouse_capture = true;
    app.split = Default::default();

    // 3. OS-aware selection hint
    app.interaction.pane_selection = Some(PaneSelection {
        pane: SelectionPane::Transcript,
        thread_id: Some("trunk".to_string()),
        anchor: (0, 0),
        focus: (0, 3),
        dragging: false,
        drag_moved: true,
        press_pos: None,
        cell_cols: None,
        selected_text: Some("abc".to_string()),
    });
    app.ui_prefs.keymap.preset = KeymapPreset::Standard;
    let (std_sel, _) = status_row(&mut app, 120, 20);
    assert!(
        std_sel.contains("Selection active · Ctrl+Shift+C / Right-click copy · Esc clear"),
        "{std_sel}"
    );
    app.ui_prefs.keymap.preset = KeymapPreset::MacOs;
    let (mac_sel, _) = status_row(&mut app, 120, 20);
    assert!(
        mac_sel.contains("Selection active · Cmd+C / Right-click copy · Esc clear"),
        "{mac_sel}"
    );
    app.clear_pane_selection();

    // 4. Dynamic Help chord in WRITE status hints when Help is bound
    app.ui_prefs.chrome_visibility.compact_hints = false;
    app.ui_prefs
        .keymap
        .bind(BindableAction::Help, "f5")
        .unwrap();
    let (hint_row, _) = status_row(&mut app, 140, 20);
    assert!(
        hint_row.contains("F5 help"),
        "Expected dynamic F5 help hint:\n{hint_row}"
    );
    app.ui_prefs.keymap.unbind(BindableAction::Help);

    // 5. Safe Unicode truncation of sidebar rows with CJK/emoji titles when overflow is off
    app.ui_prefs.sidebar_layout.mode = SidebarMode::Fixed;
    app.ui_prefs.sidebar_layout.fixed_cols = 24;
    app.ui_prefs.sidebar_layout.overflow = false;
    app.thread_store.threads = vec![
        ThreadItem {
            id: "t-uni".to_string(),
            title: "日本語の非常に長いタイトル🦀🔥✨🎉🚀".to_string(),
            custom_name: None,
            anchors: Vec::new(),
        },
        ThreadItem {
            id: "t-other".to_string(),
            title: "Other".to_string(),
            custom_name: None,
            anchors: Vec::new(),
        },
    ];
    app.thread_store.active_thread_id = "t-other".to_string();
    app.set_focus(FocusedPane::Composer);
    let uni_screen = render_screen(&mut app, 80, 14);
    assert!(
        uni_screen.contains("…│"),
        "Truncated Unicode sidebar row should end with ellipsis right before border:\n{uni_screen}"
    );
    for line in uni_screen.lines() {
        assert_eq!(line.chars().count(), 80, "Line cell count mismatch: {line}");
    }
}

#[test]
fn active_view_only_dynamic_sidebar_width_and_worktree_footer_alignment() {
    let mut app = App::new();
    app.ui_prefs.sidebar_layout.mode = SidebarMode::Dynamic;
    app.thread_store.threads.push(ThreadItem {
        id: "t-1".to_string(),
        title: "Main".to_string(),
        custom_name: None,
        anchors: Vec::new(),
    });
    app.thread_store.active_thread_id = "t-1".to_string();
    app.thread_store.thread_meta.insert(
        "t-1".to_string(),
        ThreadMeta {
            thread_id: "t-1".to_string(),
            kind: ThreadKind::Agent,
            ..ThreadMeta::default()
        },
    );

    app.worktree_panel.sidebar_view = SidebarView::Grein;
    let grein_no_wt = compute_sidebar_width(&app, 120);

    app.worktree_panel.worktrees = vec![WorktreeEntry {
        repo_root: "/repos/demo".to_string(),
        repo_name: "demo".to_string(),
        path: "/repos/demo-wt/feat-super-long-worktree-branch-name".to_string(),
        branch: Some("feat/super-long-worktree-branch-name".to_string()),
        head_short: None,
        is_detached: false,
        is_primary: true,
        is_grein_managed: true,
        dirty_count: 2,
        added_lines: 12,
        deleted_lines: 3,
        attached_thread_ids: vec!["t-1".to_string()],
    }];

    app.worktree_panel.sidebar_view = SidebarView::Grein;
    let grein_with_wt = compute_sidebar_width(&app, 120);
    app.worktree_panel.sidebar_view = SidebarView::Worktrees;
    let wt_width = compute_sidebar_width(&app, 120);

    assert_eq!(
        grein_no_wt, grein_with_wt,
        "Worktrees entries must not stretch active Grein sidebar width"
    );
    assert!(
        wt_width > grein_with_wt,
        "Worktrees view ({wt_width}) should widen for long branches while Grein ({grein_with_wt}) stays compact"
    );

    // Wide Grein thread title must not stretch Worktrees view when Worktrees entries are compact
    app.worktree_panel.worktrees[0].branch = Some("main".to_string());
    app.worktree_panel.sidebar_view = SidebarView::Worktrees;
    let wt_compact = compute_sidebar_width(&app, 120);
    app.thread_store.threads[0].title =
        "Very long agent thread title that should only affect Grein".to_string();
    let wt_with_long_grein = compute_sidebar_width(&app, 120);
    assert_eq!(
        wt_compact, wt_with_long_grein,
        "Grein titles must not stretch Worktrees sidebar width"
    );

    // Narrow Worktrees sidebar footer preserves repo/wt counts and aligns cleanly
    app.ui_prefs.sidebar_layout.mode = SidebarMode::Fixed;
    app.ui_prefs.sidebar_layout.fixed_cols = 30;
    app.worktree_panel.sidebar_view = SidebarView::Worktrees;
    app.set_focus(FocusedPane::Tree);
    let wt_screen = render_screen(&mut app, 90, 14);
    assert!(
        wt_screen.contains("│ Target:") && wt_screen.contains("· 1 repos · 1 wt"),
        "Worktrees footer must align with 1-space padding and preserve counts:\n{wt_screen}"
    );
}

#[test]
fn ansi_preset_settings_modal_with_256color_fallback_emits_zero_rgb_cells() {
    let mut app = App::new();
    app.ui_prefs.theme_preset = ThemePreset::Ansi;
    app.ui_prefs.theme_palette = ThemePalette::from_preset(ThemePreset::Ansi);
    app.open_theme_picker_on_tab(SettingsModalTab::Themes);

    let mut terminal = Terminal::new(TestBackend::new(90, 24)).unwrap();
    terminal
        .draw(|f| render_app_mut_with_color_support(f, &mut app, false))
        .unwrap();
    let buf = terminal.backend().buffer();
    let mut screen = String::new();
    let mut rgb_cells = Vec::new();
    for y in 0..buf.area.height {
        for x in 0..buf.area.width {
            let cell = &buf[(x, y)];
            screen.push_str(cell.symbol());
            if matches!(cell.fg, Color::Rgb(..)) {
                rgb_cells.push(cell.fg);
            }
            if matches!(cell.bg, Color::Rgb(..)) {
                rgb_cells.push(cell.bg);
            }
        }
        screen.push('\n');
    }
    assert!(screen.contains("Appearance & Settings"), "{screen}");
    assert!(
        rgb_cells.is_empty(),
        "ThemePreset::Ansi with truecolor=false must emit zero Color::Rgb cells in Settings Themes swatches: {rgb_cells:?}"
    );
}

#[test]
fn expire_toast_clears_notice_on_else_branch_and_slash_tip_uses_info_kind() {
    let mut app = App::new();
    app.set_positive_toast("Copied line");
    assert!(app.toast.notice.is_some());
    // Overwrite status_notice out-of-band so expire_toast_if_needed hits the else branch
    app.interaction.status_notice = Some("Different notice".to_string());
    assert!(
        !app.expire_toast_if_needed(Instant::now() + DEFAULT_TOAST_TTL + Duration::from_secs(1))
    );
    assert!(
        app.toast.notice.is_none(),
        "expire_toast_if_needed else branch must clear stale toast.notice"
    );

    app.submit_composer_prompt("/help");
    let notice = app.status_notice().expect("slash tip notice");
    assert_eq!(notice.kind, StatusNoticeKind::Info);
    assert!(notice.text.contains("/:help"));

    app.submit_composer_prompt("normal prompt");
    assert_eq!(app.status_notice(), None);
}
