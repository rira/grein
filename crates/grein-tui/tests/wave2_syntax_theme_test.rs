use std::sync::Arc;

use grein_core::ThreadKind;
use grein_tui::app::{App, FocusedPane};
use grein_tui::diff_card::DiffCard;
use grein_tui::engine_port::{
    HydratedSession, HydratedThread, PtyCell, PtyColor, PtyScreenSnapshot, ThreadMeta,
    TuiEngineEvent, WorktreeEntry,
};
use grein_tui::markdown::{
    render_ansi_text_with_theme, render_markdown_lines_with_width_and_theme,
};
use grein_tui::pager::PagerRunner;
use grein_tui::render::{
    render_app_mut, render_app_mut_with_color_support, render_with_color_support, theme_text_fg,
};
use grein_tui::runner::{apply_engine_event, apply_hydrated_session, draw_frame_mut};
use grein_tui::search::{
    highlight_lines_with_matches_themed, SearchDirection, TranscriptSearchState,
};
use grein_tui::split::{SlotAssignment, SplitLayout};
use grein_tui::syntax::{
    default_highlighter, highlight_code_line_with_palette, highlight_code_lines_with_palette, Lang,
    SyntaxPalette,
};
use grein_tui::theme::{rgb_to_xterm256, ThemePalette, ThemePreset};
use grein_tui::transcript::{ThreadTranscript, TranscriptBlock};
use grein_tui::ui::navigator::{TreeNavigator, TreeNavigatorState, TreeNode};
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier};
use ratatui::text::Line;
use ratatui::widgets::{StatefulWidget, Widget};
use ratatui::Terminal;

fn line_text(line: &Line<'_>) -> String {
    line.spans.iter().map(|s| s.content.as_ref()).collect()
}

fn find_span<'a>(line: &'a Line<'a>, needle: &str) -> &'a ratatui::text::Span<'a> {
    line.spans
        .iter()
        .find(|s| s.content.contains(needle))
        .unwrap_or_else(|| panic!("expected span containing {needle:?} in {:?}", line.spans))
}

#[test]
fn syntax_palette_adapts_across_all_16_presets_and_256color_and_styles_code_and_diff() {
    let ansi = ThemePalette::from_preset(ThemePreset::Ansi);
    let ansi_syn = SyntaxPalette::from_theme(&ansi);
    assert_eq!(ansi_syn.keyword, Color::Magenta);
    assert_eq!(ansi_syn.function, Color::Blue);
    assert_eq!(ansi_syn.type_name, Color::Cyan);
    assert_eq!(ansi_syn.string, Color::Green);
    assert_eq!(ansi_syn.number, Color::LightYellow);
    assert_eq!(ansi_syn.comment, Color::DarkGray);
    assert_eq!(ansi_syn.attribute, Color::LightBlue);
    assert_eq!(ansi_syn.operator, ansi.muted);
    assert_eq!(ansi_syn.diff_add, Color::Green);
    assert_eq!(ansi_syn.diff_remove, Color::Red);
    assert_eq!(ansi_syn.diff_hunk, Color::Cyan);
    assert_eq!(ansi_syn.diff_meta, Color::Yellow);

    for &preset in ThemePreset::all() {
        let theme = ThemePalette::from_preset(preset);
        let syn = SyntaxPalette::from_theme(&theme);
        if preset != ThemePreset::Ansi {
            assert_ne!(
                syn.attribute, syn.type_name,
                "{preset:?} attribute collided with type_name"
            );
            assert_ne!(
                syn.attribute, syn.number,
                "{preset:?} attribute collided with number"
            );
            for color in [
                syn.keyword,
                syn.function,
                syn.type_name,
                syn.string,
                syn.number,
                syn.comment,
                syn.attribute,
                syn.operator,
                syn.diff_add,
                syn.diff_remove,
                syn.diff_hunk,
                syn.diff_meta,
            ] {
                assert_ne!(
                    color,
                    Color::Reset,
                    "{preset:?} produced Reset syntax token"
                );
                assert_ne!(color, theme.panel_bg, "{preset:?} collided with panel_bg");
            }
        }

        let adapted = theme.adapt_for_color_support(false);
        let adapted_syn = SyntaxPalette::from_theme(&adapted);
        for color in [
            adapted_syn.keyword,
            adapted_syn.function,
            adapted_syn.type_name,
            adapted_syn.string,
            adapted_syn.number,
            adapted_syn.comment,
            adapted_syn.attribute,
            adapted_syn.operator,
            adapted_syn.diff_add,
            adapted_syn.diff_remove,
            adapted_syn.diff_hunk,
            adapted_syn.diff_meta,
        ] {
            assert!(
                !matches!(color, Color::Rgb(..)),
                "{preset:?} adapted syntax palette emitted RGB {color:?}"
            );
        }
    }

    let latte = ThemePalette::from_preset(ThemePreset::CatppuccinLatte);
    let latte_syn = SyntaxPalette::from_theme(&latte);
    let rust = highlight_code_lines_with_palette(
        "rust",
        "#[derive(Debug)]\npub fn add(x: usize) -> usize { x + 1 } // ok\nlet s = \"hi\";",
        &latte_syn,
    );
    assert_eq!(
        find_span(&rust[0], "#[derive(Debug)]").style.fg,
        Some(latte_syn.attribute)
    );
    assert_eq!(find_span(&rust[1], "pub").style.fg, Some(latte_syn.keyword));
    assert_eq!(
        find_span(&rust[1], "usize").style.fg,
        Some(latte_syn.type_name)
    );
    assert_eq!(find_span(&rust[1], "1").style.fg, Some(latte_syn.number));
    assert_eq!(
        find_span(&rust[1], "// ok").style.fg,
        Some(latte_syn.comment)
    );
    assert_eq!(
        find_span(&rust[2], "\"hi\"").style.fg,
        Some(latte_syn.string)
    );

    let mut in_block = false;
    let line_hl =
        highlight_code_line_with_palette(Lang::Rust, "let n = 42;", &mut in_block, &latte_syn);
    assert_eq!(find_span(&line_hl, "let").style.fg, Some(latte_syn.keyword));
    assert_eq!(find_span(&line_hl, "42").style.fg, Some(latte_syn.number));

    let md = "```diff\n--- a/x\n@@ -1 +1 @@\n-old\n+new\n ctx\n```";
    let md_lines = render_markdown_lines_with_width_and_theme(md, 80, &latte);
    assert_eq!(md_lines[1].spans[0].style.fg, Some(latte_syn.diff_meta));
    assert_eq!(md_lines[2].spans[0].style.fg, Some(latte_syn.diff_hunk));
    assert_eq!(md_lines[3].spans[0].style.fg, Some(latte_syn.diff_remove));
    assert_eq!(md_lines[4].spans[0].style.fg, Some(latte_syn.diff_add));
    assert_eq!(md_lines[5].spans[0].style.fg, Some(latte.text));
}

#[test]
fn themed_search_and_ansi_stderr_avoid_hardcoded_colors() {
    for preset in [
        ThemePreset::TokyoNight,
        ThemePreset::CatppuccinLatte,
        ThemePreset::Ansi,
    ] {
        let theme = ThemePalette::from_preset(preset);
        let lines = vec![Line::from("alpha target beta target gamma")];
        let mut search = TranscriptSearchState::default();
        search.open(SearchDirection::Forward);
        search.query = "target".to_string();
        search.recompute_matches(&lines, None);

        let hl = highlight_lines_with_matches_themed(lines, &search.matches, Some(0), &theme);
        let active = hl[0]
            .spans
            .iter()
            .find(|s| s.content == "target" && s.style.add_modifier.contains(Modifier::BOLD))
            .expect("active match span");
        let inactive = hl[0]
            .spans
            .iter()
            .find(|s| s.content == "target" && !s.style.add_modifier.contains(Modifier::BOLD))
            .expect("inactive match span");

        assert_eq!(active.style.bg, Some(theme.accent));
        assert_ne!(active.style.fg, Some(Color::Reset));
        assert_ne!(active.style.fg, active.style.bg);
        assert_eq!(inactive.style.bg, Some(theme.selection_bg));
        assert_eq!(inactive.style.fg, Some(theme.selection_fg));

        let adapted = theme.adapt_for_color_support(false);
        let adapted_hl = highlight_lines_with_matches_themed(
            vec![Line::from("alpha target beta")],
            &search.matches[..1],
            Some(0),
            &adapted,
        );
        for span in &adapted_hl[0].spans {
            assert!(!matches!(span.style.fg, Some(Color::Rgb(..))));
            assert!(!matches!(span.style.bg, Some(Color::Rgb(..))));
        }

        let stderr_lines = render_ansi_text_with_theme("[stderr]\nfailed", &theme);
        assert_eq!(stderr_lines[0].spans[0].style.fg, Some(theme.error));

        let fence_ansi =
            render_markdown_lines_with_width_and_theme("```ansi\n[stderr]\nwarn\n```", 80, &theme);
        assert_eq!(fence_ansi[0].spans[0].style.fg, Some(theme.error));

        let mut transcript = ThreadTranscript::new();
        transcript.complete_shell("cmd", String::new(), "oops\n".into(), 1);
        let rendered_shell = transcript.render_lines_with_theme(80, &theme);
        let stderr_hdr = rendered_shell
            .iter()
            .find(|l| line_text(l) == "[stderr]")
            .expect("shell [stderr] header");
        assert_eq!(stderr_hdr.spans[0].style.fg, Some(theme.error));
    }
}

#[test]
fn diff_card_and_tree_navigator_support_theme_palette() {
    struct NoopPager;
    impl PagerRunner for NoopPager {
        fn run_pager(&self, _payload: &str) -> std::io::Result<()> {
            Ok(())
        }
    }

    let latte = ThemePalette::from_preset(ThemePreset::CatppuccinLatte);
    let card = DiffCard::builder()
        .diff_content("@@ -1 +1 @@\n-old\n+new\n ctx")
        .reply_anchor("Turn 3")
        .pager_runner(NoopPager)
        .theme(&latte)
        .build();

    let mut buf = Buffer::empty(Rect::new(0, 0, 30, 6));
    (&card).render(Rect::new(0, 0, 30, 6), &mut buf);
    assert_eq!(buf[(0, 0)].fg, latte.accent);
    assert_eq!(buf[(0, 1)].fg, latte.accent);
    assert_eq!(buf[(0, 2)].fg, latte.diff_del);
    assert_eq!(buf[(0, 3)].fg, latte.diff_add);
    assert_eq!(buf[(1, 4)].fg, latte.text);

    let ansi = ThemePalette::from_preset(ThemePreset::Ansi);
    let ansi_card = card.with_theme(&ansi);
    let mut ansi_buf = Buffer::empty(Rect::new(0, 0, 30, 6));
    (&ansi_card).render(Rect::new(0, 0, 30, 6), &mut ansi_buf);
    assert_eq!(ansi_buf[(1, 4)].fg, ansi.muted);

    let nodes = vec![TreeNode::branch(
        "root",
        "Root",
        vec![TreeNode::leaf("child", "Child")],
    )];
    let mut nav_state = TreeNavigatorState::new(nodes);
    let mut nav_buf = Buffer::empty(Rect::new(0, 0, 24, 6));
    TreeNavigator::new()
        .title("Nav")
        .focused(true)
        .theme(&latte)
        .render(Rect::new(0, 0, 24, 6), &mut nav_buf, &mut nav_state);
    assert_eq!(nav_buf[(0, 0)].fg, latte.border_focused);
    assert_eq!(nav_buf[(1, 1)].bg, latte.selection_bg);
    assert_eq!(nav_buf[(1, 1)].fg, latte.selection_fg);
    assert_eq!(nav_buf[(1, 2)].fg, latte.text);

    let mut unfocused_buf = Buffer::empty(Rect::new(0, 0, 24, 6));
    TreeNavigator::new()
        .title("Nav")
        .focused(false)
        .theme(&latte)
        .render(Rect::new(0, 0, 24, 6), &mut unfocused_buf, &mut nav_state);
    assert_eq!(unfocused_buf[(0, 0)].fg, latte.border_unfocused);
    assert!(unfocused_buf[(0, 0)].modifier.contains(Modifier::DIM));

    let mut ansi_nav_buf = Buffer::empty(Rect::new(0, 0, 24, 6));
    TreeNavigator::new()
        .title("Nav")
        .focused(true)
        .theme(&ansi)
        .render(Rect::new(0, 0, 24, 6), &mut ansi_nav_buf, &mut nav_state);
    assert_eq!(ansi_nav_buf[(1, 2)].fg, Color::Reset);
}

#[test]
fn panel_bg_reset_decouples_theme_text_across_markdown_cards_and_worktree_diff() {
    let mut transparent = ThemePalette::from_preset(ThemePreset::Ansi);
    transparent.text = Color::White;
    assert_eq!(transparent.panel_bg, Color::Reset);
    assert_eq!(theme_text_fg(&transparent), None);

    let md_lines = render_markdown_lines_with_width_and_theme(
        "Plain body\n\n| A |\n| --- |\n| cell |",
        80,
        &transparent,
    );
    assert_eq!(md_lines[0].spans[0].style.fg, None);
    let cell_line = md_lines
        .iter()
        .find(|l| line_text(l).contains("cell"))
        .expect("table cell row");
    let cell_span = find_span(cell_line, "cell");
    assert_eq!(cell_span.style.fg, None);

    let mut t = ThreadTranscript::new();
    t.blocks.push(TranscriptBlock::JoinLandmark {
        source: "worker".into(),
        diff_stats: Some((1, 0)),
        summary: "Merged summary".into(),
    });
    let join_lines = t.render_lines_with_theme(80, &transparent);
    let sum_line = join_lines
        .iter()
        .find(|l| line_text(l).contains("Merged summary"))
        .expect("join summary");
    assert_eq!(find_span(sum_line, "Merged summary").style.fg, None);

    let mut app = App::new();
    app.ui_prefs.theme_preset = ThemePreset::Ansi;
    app.ui_prefs.theme_palette = transparent.clone();
    app.set_focus(FocusedPane::Tree);
    app.worktree_panel.sidebar_view = grein_tui::app::SidebarView::Worktrees;
    app.worktree_panel.worktrees = vec![WorktreeEntry {
        repo_root: "/repo".into(),
        repo_name: "repo".into(),
        path: "/repo/wt".into(),
        branch: Some("feat".into()),
        head_short: None,
        is_detached: false,
        is_primary: false,
        is_grein_managed: true,
        dirty_count: 1,
        added_lines: 1,
        deleted_lines: 0,
        attached_thread_ids: Vec::new(),
    }];
    app.worktree_panel.worktree_selected_idx = 1;
    app.worktree_panel.worktree_diff_preview = " context line\n+added".into();

    let mut terminal = Terminal::new(TestBackend::new(100, 20)).unwrap();
    draw_frame_mut(&mut terminal, &mut app).unwrap();
    let buf = terminal.backend().buffer();
    let mut found_context = false;
    for y in 0..buf.area.height {
        let row: String = (0..buf.area.width).map(|x| buf[(x, y)].symbol()).collect();
        if let Some(byte_idx) = row.find("context line") {
            let col = row[..byte_idx].chars().count() as u16;
            assert_eq!(buf[(col, y)].fg, Color::Reset);
            found_context = true;
        }
    }
    assert!(found_context, "expected worktree diff context line");
}

#[test]
fn pty_interior_adapts_rgb_to_256color_and_themes_default_cells() {
    let mut app = App::new();
    apply_hydrated_session(
        &mut app,
        &HydratedSession {
            active_thread_id: "t-term".into(),
            threads: vec![HydratedThread {
                id: "t-term".into(),
                title: "Term".into(),
                custom_name: None,
                agent_provider: None,
                turns: Vec::new(),
                ..HydratedThread::default()
            }],
        },
    );
    apply_engine_event(
        &mut app,
        TuiEngineEvent::ThreadMetadataUpdated {
            meta: vec![ThreadMeta {
                thread_id: "t-term".into(),
                kind: ThreadKind::Terminal,
                ..ThreadMeta::default()
            }],
        },
    );

    let mut row = vec![PtyCell::default(); 20];
    row[0] = PtyCell {
        contents: "R".into(),
        fg: PtyColor::Rgb(200, 100, 50),
        bg: PtyColor::Rgb(10, 20, 30),
        ..PtyCell::default()
    };
    row[1] = PtyCell {
        contents: "D".into(),
        fg: PtyColor::Default,
        bg: PtyColor::Default,
        ..PtyCell::default()
    };
    apply_engine_event(
        &mut app,
        TuiEngineEvent::PtyScreenUpdated {
            thread_id: "t-term".into(),
            snapshot: PtyScreenSnapshot {
                rows: 4,
                cols: 20,
                cells: vec![row],
                ..PtyScreenSnapshot::default()
            },
        },
    );
    app.ui_prefs.sidebar_hidden = true;
    app.set_focus(FocusedPane::Terminal);

    let mut term_256 = Terminal::new(TestBackend::new(40, 10)).unwrap();
    term_256
        .draw(|f| render_with_color_support(f, &app, false))
        .unwrap();
    let buf_256 = term_256.backend().buffer();
    for cell in buf_256.content() {
        assert!(
            !matches!(cell.fg, Color::Rgb(..)),
            "256-color buffer leaked RGB fg"
        );
        assert!(
            !matches!(cell.bg, Color::Rgb(..)),
            "256-color buffer leaked RGB bg"
        );
    }
    assert_eq!(
        buf_256[(0, 1)].fg,
        Color::Indexed(rgb_to_xterm256(200, 100, 50))
    );
    assert_eq!(
        buf_256[(0, 1)].bg,
        Color::Indexed(rgb_to_xterm256(10, 20, 30))
    );
    let adapted_theme = app.ui_prefs.theme_palette.adapt_for_color_support(false);
    assert_eq!(buf_256[(1, 1)].fg, adapted_theme.text);
    assert_eq!(buf_256[(1, 1)].bg, adapted_theme.panel_bg);

    app.ui_prefs.theme_preset = ThemePreset::Ansi;
    app.ui_prefs.theme_palette = ThemePalette::from_preset(ThemePreset::Ansi);
    let mut term_ansi = Terminal::new(TestBackend::new(40, 10)).unwrap();
    term_ansi
        .draw(|f| render_with_color_support(f, &app, true))
        .unwrap();
    let buf_ansi = term_ansi.backend().buffer();
    assert_eq!(buf_ansi[(1, 1)].fg, Color::Reset);
    assert_eq!(buf_ansi[(1, 1)].bg, Color::Reset);
}

#[test]
fn plain_fences_have_dim_weight_parity_and_split_titles_and_borders_show_focus_contrast() {
    let tokyo = ThemePalette::from_preset(ThemePreset::TokyoNight);
    let fence = render_markdown_lines_with_width_and_theme("```\nplain line\n```", 80, &tokyo);
    let plain_span = find_span(&fence[1], "plain line");
    assert_eq!(plain_span.style.fg, Some(tokyo.inline_code));
    assert_eq!(plain_span.style.bg, None);
    assert!(!plain_span.style.add_modifier.contains(Modifier::DIM));
    assert!(!line_text(&fence[1]).starts_with("│ "));

    let mut app = App::new();
    apply_hydrated_session(
        &mut app,
        &HydratedSession {
            active_thread_id: "a1".into(),
            threads: vec![
                HydratedThread {
                    id: "a1".into(),
                    title: "Alpha".into(),
                    custom_name: Some("Alpha".into()),
                    agent_provider: None,
                    turns: Vec::new(),
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "a2".into(),
                    title: "Beta".into(),
                    custom_name: Some("Beta".into()),
                    agent_provider: None,
                    turns: Vec::new(),
                    ..HydratedThread::default()
                },
            ],
        },
    );
    app.split
        .pin_with_assignment(
            "a2",
            SlotAssignment {
                layout: SplitLayout::TwoEqual,
                pin_slot: 0,
                stage_slot: 1,
            },
        )
        .unwrap();
    app.request_activate_thread("a1", true);

    let mut terminal = Terminal::new(TestBackend::new(120, 24)).unwrap();
    draw_frame_mut(&mut terminal, &mut app).unwrap();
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
    let buf = terminal.backend().buffer();

    // Focused border is BOLD, unfocused border is DIM
    assert!(buf[(right_hit.outer_rect.x, right_hit.outer_rect.y)]
        .modifier
        .contains(Modifier::BOLD));
    assert!(buf[(left_hit.outer_rect.x, left_hit.outer_rect.y)]
        .modifier
        .contains(Modifier::DIM));

    // Focused title uses text + BOLD, unfocused title uses muted
    let find_col_in_row = |y: u16, x_start: u16, width: u16, needle: &str| -> u16 {
        let row: String = (x_start..x_start + width)
            .map(|x| buf[(x, y)].symbol())
            .collect();
        let byte_idx = row
            .find(needle)
            .unwrap_or_else(|| panic!("missing {needle} in {row}"));
        x_start + row[..byte_idx].chars().count() as u16
    };
    let focused_title_x = find_col_in_row(
        right_hit.outer_rect.y,
        right_hit.outer_rect.x,
        right_hit.outer_rect.width,
        "Alpha",
    );
    let unfocused_title_x = find_col_in_row(
        left_hit.outer_rect.y,
        left_hit.outer_rect.x,
        left_hit.outer_rect.width,
        "Beta",
    );
    assert_eq!(
        buf[(focused_title_x, right_hit.outer_rect.y)].fg,
        tokyo.text
    );
    assert!(buf[(focused_title_x, right_hit.outer_rect.y)]
        .modifier
        .contains(Modifier::BOLD));
    assert_eq!(
        buf[(unfocused_title_x, left_hit.outer_rect.y)].fg,
        tokyo.muted
    );
    assert!(!buf[(unfocused_title_x, left_hit.outer_rect.y)]
        .modifier
        .contains(Modifier::BOLD));

    let _ = Arc::new(0);
    let _ = render_app_mut;
}

#[test]
fn split_view_ansi_pty_interior_with_256color_support_emits_no_rgb_cells() {
    let mut app = App::new();
    app.ui_prefs.theme_preset = ThemePreset::Ansi;
    app.ui_prefs.theme_palette = ThemePalette::from_preset(ThemePreset::Ansi);
    app.ui_prefs.sidebar_hidden = true;
    apply_hydrated_session(
        &mut app,
        &HydratedSession {
            active_thread_id: "t-agent".into(),
            threads: vec![
                HydratedThread {
                    id: "t-agent".into(),
                    title: "Agent".into(),
                    custom_name: None,
                    agent_provider: None,
                    turns: Vec::new(),
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "t-term".into(),
                    title: "Shell".into(),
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
                    thread_id: "t-agent".into(),
                    kind: ThreadKind::Agent,
                    ..ThreadMeta::default()
                },
                ThreadMeta {
                    thread_id: "t-term".into(),
                    kind: ThreadKind::Terminal,
                    ..ThreadMeta::default()
                },
            ],
        },
    );

    let mut row = vec![PtyCell::default(); 30];
    row[0] = PtyCell {
        contents: "S".into(),
        fg: PtyColor::Rgb(200, 100, 50),
        bg: PtyColor::Rgb(10, 20, 30),
        ..PtyCell::default()
    };
    row[1] = PtyCell {
        contents: "D".into(),
        fg: PtyColor::Default,
        bg: PtyColor::Default,
        ..PtyCell::default()
    };
    apply_engine_event(
        &mut app,
        TuiEngineEvent::PtyScreenUpdated {
            thread_id: "t-term".into(),
            snapshot: PtyScreenSnapshot {
                rows: 4,
                cols: 30,
                cells: vec![row],
                ..PtyScreenSnapshot::default()
            },
        },
    );

    app.split
        .pin_with_assignment(
            "t-term",
            SlotAssignment {
                layout: SplitLayout::TwoEqual,
                pin_slot: 0,
                stage_slot: 1,
            },
        )
        .unwrap();
    app.request_activate_thread("t-agent", true);

    let mut terminal = Terminal::new(TestBackend::new(100, 20)).unwrap();
    terminal
        .draw(|f| render_app_mut_with_color_support(f, &mut app, false))
        .unwrap();

    let term_hit = app
        .split
        .hit_for_slot(grein_tui::split::SlotId::Slot1)
        .expect("pinned split terminal hit")
        .clone();
    let inner = term_hit.content_inner.expect("split PTY interior rect");
    let buf = terminal.backend().buffer();

    for y in inner.y..inner.y + inner.height {
        for x in inner.x..inner.x + inner.width {
            let cell = &buf[(x, y)];
            assert!(
                !matches!(cell.fg, Color::Rgb(..)),
                "split PTY interior leaked Color::Rgb fg at ({x}, {y}): {:?}",
                cell.fg
            );
            assert!(
                !matches!(cell.bg, Color::Rgb(..)),
                "split PTY interior leaked Color::Rgb bg at ({x}, {y}): {:?}",
                cell.bg
            );
        }
    }
    assert_eq!(buf[(inner.x, inner.y)].symbol(), "S");
    assert_eq!(
        buf[(inner.x, inner.y)].fg,
        Color::Indexed(rgb_to_xterm256(200, 100, 50))
    );
    assert_eq!(
        buf[(inner.x, inner.y)].bg,
        Color::Indexed(rgb_to_xterm256(10, 20, 30))
    );
    assert_eq!(buf[(inner.x + 1, inner.y)].fg, Color::Reset);
    assert_eq!(buf[(inner.x + 1, inner.y)].bg, Color::Reset);
}

#[test]
fn tree_navigator_selected_unfocused_contrast_and_syntax_attribute_wcag_aa() {
    fn xterm256_to_rgb(idx: u8) -> (u8, u8, u8) {
        const CUBE: [u8; 6] = [0, 95, 135, 175, 215, 255];
        match idx {
            16..=231 => {
                let n = idx - 16;
                (
                    CUBE[(n / 36) as usize],
                    CUBE[((n % 36) / 6) as usize],
                    CUBE[(n % 6) as usize],
                )
            }
            232..=255 => {
                let v = 8 + 10 * (idx - 232);
                (v, v, v)
            }
            _ => panic!("unexpected xterm256 index {idx}"),
        }
    }
    fn rgb_of(color: Color) -> (u8, u8, u8) {
        match color {
            Color::Rgb(r, g, b) => (r, g, b),
            Color::Indexed(i) => xterm256_to_rgb(i),
            other => panic!("expected Rgb or Indexed, got {other:?}"),
        }
    }
    fn rel_lum(c: Color) -> f64 {
        let (r, g, b) = rgb_of(c);
        let ch = |v: u8| {
            let x = f64::from(v) / 255.0;
            if x <= 0.03928 {
                x / 12.92
            } else {
                ((x + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * ch(r) + 0.7152 * ch(g) + 0.0722 * ch(b)
    }
    fn contrast(a: Color, b: Color) -> f64 {
        let (la, lb) = (rel_lum(a), rel_lum(b));
        let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
        (hi + 0.05) / (lo + 0.05)
    }

    // 1. All 15 RGB presets pass 4.5:1 for SyntaxPalette::attribute & function in truecolor & 256-color modes
    for &preset in ThemePreset::all() {
        if preset == ThemePreset::Ansi {
            continue;
        }
        let base = ThemePalette::from_preset(preset);
        for truecolor in [true, false] {
            let adapted = base.adapt_for_color_support(truecolor);
            let syn = SyntaxPalette::from_theme(&adapted);
            let cr_attr = contrast(syn.attribute, adapted.panel_bg);
            assert!(
                cr_attr >= 4.5,
                "{preset:?} (truecolor={truecolor}) SyntaxPalette::attribute contrast = {cr_attr:.2} < 4.5"
            );
            let cr_fn = contrast(syn.function, adapted.panel_bg);
            assert!(
                cr_fn >= 4.5,
                "{preset:?} (truecolor={truecolor}) SyntaxPalette::function contrast = {cr_fn:.2} < 4.5"
            );
        }
    }

    // 2. TreeNavigator selected+unfocused row has >= 4.0:1 contrast against border_unfocused
    let latte = ThemePalette::from_preset(ThemePreset::CatppuccinLatte);
    let nodes = vec![TreeNode::leaf("root", "Root")];
    let mut nav_state = TreeNavigatorState::new(nodes);
    let mut buf = Buffer::empty(Rect::new(0, 0, 24, 5));
    TreeNavigator::new()
        .title("Nav")
        .focused(false)
        .theme(&latte)
        .render(Rect::new(0, 0, 24, 5), &mut buf, &mut nav_state);
    assert_eq!(buf[(1, 1)].bg, latte.border_unfocused);
    assert!(
        contrast(buf[(1, 1)].fg, latte.border_unfocused) >= 4.0,
        "selected+unfocused row contrast < 4.0: {:?}",
        buf[(1, 1)]
    );

    // 3. Focused terminal title uses theme.text + BOLD and meets >= 4.5:1 on RosePineDawn, CatppuccinLatte, SolarizedDark
    for preset in [
        ThemePreset::RosePineDawn,
        ThemePreset::CatppuccinLatte,
        ThemePreset::SolarizedDark,
    ] {
        let mut app = App::new();
        app.ui_prefs.theme_preset = preset;
        app.ui_prefs.theme_palette = ThemePalette::from_preset(preset);
        apply_hydrated_session(
            &mut app,
            &HydratedSession {
                active_thread_id: "t-term".into(),
                threads: vec![HydratedThread {
                    id: "t-term".into(),
                    title: "ShellBox".into(),
                    custom_name: Some("ShellBox".into()),
                    agent_provider: None,
                    turns: Vec::new(),
                    ..HydratedThread::default()
                }],
            },
        );
        apply_engine_event(
            &mut app,
            TuiEngineEvent::ThreadMetadataUpdated {
                meta: vec![ThreadMeta {
                    thread_id: "t-term".into(),
                    kind: ThreadKind::Terminal,
                    ..ThreadMeta::default()
                }],
            },
        );
        app.set_focus(FocusedPane::Terminal);
        let mut terminal = Terminal::new(TestBackend::new(80, 12)).unwrap();
        draw_frame_mut(&mut terminal, &mut app).unwrap();
        let buf = terminal.backend().buffer();
        let top_row: String = (0..80).map(|x| buf[(x, 0)].symbol()).collect();
        let byte_idx = top_row.find("[ShellBox]").expect("focused terminal title");
        let col = top_row[..byte_idx].chars().count() as u16;
        assert_eq!(buf[(col, 0)].fg, app.ui_prefs.theme_palette.text);
        assert!(buf[(col, 0)].modifier.contains(Modifier::BOLD));
        assert!(
            contrast(buf[(col, 0)].fg, app.ui_prefs.theme_palette.panel_bg) >= 4.5,
            "{preset:?} focused terminal title contrast < 4.5"
        );
    }
}

#[test]
fn panel_bg_reset_with_white_text_emits_zero_white_fg_across_group_checklist_and_modals() {
    use grein_tui::engine_port::{PermissionOption, PlanEntry, PlanEntryStatus};
    use grein_tui::theme::SettingsModalTab;

    let mut transparent = ThemePalette::from_preset(ThemePreset::Ansi);
    transparent.text = Color::White;
    assert_eq!(transparent.panel_bg, Color::Reset);

    let mut app = App::new();
    app.ui_prefs.theme_preset = ThemePreset::Ansi;
    app.ui_prefs.theme_palette = transparent;
    apply_hydrated_session(
        &mut app,
        &HydratedSession {
            active_thread_id: "g1".into(),
            threads: vec![
                HydratedThread {
                    id: "g1".into(),
                    title: "Alpha Group".into(),
                    custom_name: None,
                    agent_provider: None,
                    turns: Vec::new(),
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "a1".into(),
                    title: "Child Agent".into(),
                    custom_name: None,
                    agent_provider: Some("agy".into()),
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
                    thread_id: "g1".into(),
                    kind: ThreadKind::Group,
                    ..ThreadMeta::default()
                },
                ThreadMeta {
                    thread_id: "a1".into(),
                    parent_thread_id: Some("g1".into()),
                    kind: ThreadKind::Agent,
                    ..ThreadMeta::default()
                },
            ],
        },
    );

    let assert_no_white_on_reset_bg = |buf: &Buffer, label: &str| {
        for y in 0..buf.area.height {
            for x in 0..buf.area.width {
                let cell = &buf[(x, y)];
                if cell.bg == Color::Reset {
                    assert_ne!(
                        cell.fg,
                        Color::White,
                        "{label}: cell at ({x}, {y}) symbol={:?} leaked Color::White fg",
                        cell.symbol()
                    );
                }
            }
        }
    };

    let mut term = Terminal::new(TestBackend::new(100, 26)).unwrap();

    // 1. Group Overview
    draw_frame_mut(&mut term, &mut app).unwrap();
    assert_no_white_on_reset_bg(term.backend().buffer(), "group_pane");

    // 2. Checklist (live plan + shimmer + active tool + thinking)
    app.request_activate_thread("a1", true);
    app.thread_store
        .thread_thoughts
        .insert("a1".into(), "Thinking about fix".into());
    app.thread_store.thread_plans.insert(
        "a1".into(),
        vec![PlanEntry {
            content: "Pending step".into(),
            status: PlanEntryStatus::Pending,
            priority: None,
        }],
    );
    draw_frame_mut(&mut term, &mut app).unwrap();
    assert_no_white_on_reset_bg(term.backend().buffer(), "checklist");

    // 3. Settings modal (Settings tab)
    app.open_theme_picker_on_tab(SettingsModalTab::Settings);
    draw_frame_mut(&mut term, &mut app).unwrap();
    assert_no_white_on_reset_bg(term.backend().buffer(), "settings_modal");
    app.handle_key_event(crossterm::event::KeyEvent::new(
        crossterm::event::KeyCode::Esc,
        crossterm::event::KeyModifiers::NONE,
    ));

    // 4. Help modal
    assert!(app.execute_slash_command("/help", false));
    draw_frame_mut(&mut term, &mut app).unwrap();
    assert_no_white_on_reset_bg(term.backend().buffer(), "help_modal");
    app.handle_key_event(crossterm::event::KeyEvent::new(
        crossterm::event::KeyCode::Esc,
        crossterm::event::KeyModifiers::NONE,
    ));

    // 5. Permission modal
    apply_engine_event(
        &mut app,
        TuiEngineEvent::PermissionRequested {
            request_id: "p1".into(),
            description: "Check permission text".into(),
            thread_id: Some("a1".into()),
            tool_name: Some("bash".into()),
            options: vec![
                PermissionOption {
                    option_id: "o1".into(),
                    name: "Allow once".into(),
                    kind: "allow_once".into(),
                },
                PermissionOption {
                    option_id: "o2".into(),
                    name: "Deny once".into(),
                    kind: "reject_once".into(),
                },
            ],
        },
    );
    draw_frame_mut(&mut term, &mut app).unwrap();
    assert_no_white_on_reset_bg(term.backend().buffer(), "permission_modal");
}

#[test]
fn syntax_palette_hash_functions_operators_multi_lang_and_cache() {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};

    let tokyo = ThemePalette::from_preset(ThemePreset::TokyoNight);
    let tokyo_syn = SyntaxPalette::from_theme(&tokyo);
    let mut h1 = DefaultHasher::new();
    tokyo_syn.hash(&mut h1);
    let mut h2 = DefaultHasher::new();
    tokyo_syn.hash(&mut h2);
    assert_eq!(h1.finish(), h2.finish());

    let hl = default_highlighter();
    for tag in [
        "java",
        "kotlin",
        "ruby",
        "html",
        "css",
        "dockerfile",
        "hcl",
        "zig",
        "swift",
        "csharp",
        "php",
        "lua",
        "go",
        "python",
        "rust",
        "ts",
        "sql",
        "bash",
        "yaml",
        "toml",
        "json",
        "diff",
        "rust,no_run",
        "ts:src/app.ts",
        "python{linenos=true}",
        ".rs",
    ] {
        assert!(hl.supports_language(tag), "expected support for {tag}");
    }

    let rust = highlight_code_lines_with_palette(
        "rust,no_run",
        "#[inline]\nfn compute(x: i32) -> bool { x + 1 == 2 && x != 0 }",
        &tokyo_syn,
    );
    assert_eq!(
        find_span(&rust[0], "#[inline]").style.fg,
        Some(tokyo_syn.attribute)
    );
    assert_eq!(
        find_span(&rust[1], "compute").style.fg,
        Some(tokyo_syn.function)
    );
    assert_eq!(find_span(&rust[1], "+").style.fg, Some(tokyo_syn.operator));
    assert_eq!(find_span(&rust[1], "==").style.fg, Some(tokyo_syn.operator));
    assert_eq!(find_span(&rust[1], "&&").style.fg, Some(tokyo_syn.operator));

    let cached_again = highlight_code_lines_with_palette(
        "rust,no_run",
        "#[inline]\nfn compute(x: i32) -> bool { x + 1 == 2 && x != 0 }",
        &tokyo_syn,
    );
    assert_eq!(rust, cached_again);

    let html =
        highlight_code_lines_with_palette("html", "<div class=\"card\">hi</div>", &tokyo_syn);
    assert_eq!(
        find_span(&html[0], "div").style.fg,
        Some(tokyo_syn.attribute)
    );
    assert_eq!(
        find_span(&html[0], "class").style.fg,
        Some(tokyo_syn.attribute)
    );
    assert_eq!(
        find_span(&html[0], "\"card\"").style.fg,
        Some(tokyo_syn.string)
    );

    let css = highlight_code_lines_with_palette(
        "css",
        ".btn { color: #fff; font-size: 14px; }",
        &tokyo_syn,
    );
    assert_eq!(
        find_span(&css[0], "color").style.fg,
        Some(tokyo_syn.attribute)
    );
}
