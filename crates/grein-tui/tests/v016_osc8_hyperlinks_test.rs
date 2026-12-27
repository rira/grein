use std::io::{self, Write};
use std::sync::{Arc, Mutex};

use grein_tui::app::{App, OverlayModal, PaneFocus, SideQuestionModal, ThreadItem};
use grein_tui::engine_port::{
    SideQuestionContextMode, SubagentStatus, SubagentTranscriptEntry, SubagentTranscriptEntryKind,
    SubagentTranscriptSnapshot,
};
use grein_tui::markdown::LineMeta;
use grein_tui::render::{collect_screen_link_runs_from_meta, render_mut};
use grein_tui::runner::draw_frame_mut;
use grein_tui::terminal::providers::{
    AlacrittyProvider, AppleTerminalProvider, GenericXtermProvider, GhosttyProvider,
    ITerm2Provider, KittyProvider, TmuxProvider, WezTermProvider, ZellijProvider,
};
use grein_tui::terminal::{
    sanitize_osc8_url, Osc8Backend, RawOscWriter, ScreenLinkOverlay, ScreenLinkRun,
    TerminalAdapter, TerminalEnv,
};
use ratatui::backend::{Backend, ClearType, CrosstermBackend, TestBackend, WindowSize};
use ratatui::buffer::Cell;
use ratatui::layout::{Position, Rect, Size};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Terminal;

struct SpyOscBackend {
    inner: TestBackend,
    stream: Vec<u8>,
    draw_calls: usize,
}

impl SpyOscBackend {
    fn new(width: u16, height: u16) -> Self {
        Self {
            inner: TestBackend::new(width, height),
            stream: Vec::new(),
            draw_calls: 0,
        }
    }

    fn stream_str(&self) -> String {
        String::from_utf8_lossy(&self.stream).to_string()
    }
}

impl RawOscWriter for SpyOscBackend {
    fn write_osc_bytes(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.stream.extend_from_slice(bytes);
        Ok(())
    }
}

impl Backend for SpyOscBackend {
    fn draw<'a, I>(&mut self, content: I) -> io::Result<()>
    where
        I: Iterator<Item = (u16, u16, &'a Cell)>,
    {
        self.draw_calls += 1;
        let items: Vec<(u16, u16, &'a Cell)> = content.collect();
        for (_, _, cell) in &items {
            self.stream.extend_from_slice(cell.symbol().as_bytes());
        }
        self.inner.draw(items.into_iter())
    }

    fn hide_cursor(&mut self) -> io::Result<()> {
        self.inner.hide_cursor()
    }

    fn show_cursor(&mut self) -> io::Result<()> {
        self.inner.show_cursor()
    }

    fn get_cursor_position(&mut self) -> io::Result<Position> {
        self.inner.get_cursor_position()
    }

    fn set_cursor_position<P: Into<Position>>(&mut self, position: P) -> io::Result<()> {
        self.inner.set_cursor_position(position)
    }

    fn clear(&mut self) -> io::Result<()> {
        self.inner.clear()
    }

    fn clear_region(&mut self, clear_type: ClearType) -> io::Result<()> {
        self.inner.clear_region(clear_type)
    }

    fn size(&self) -> io::Result<Size> {
        self.inner.size()
    }

    fn window_size(&mut self) -> io::Result<WindowSize> {
        self.inner.window_size()
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

#[test]
fn terminal_capabilities_osc8_hyperlinks_matches_terminal_support_matrix() {
    let bare = TerminalEnv::default();
    let truecolor_env = TerminalEnv::default().with_colorterm("truecolor");
    let vscode_env = TerminalEnv::default().with_term_program("vscode");

    let enabled_providers: Vec<Arc<dyn TerminalAdapter>> = vec![
        Arc::new(GhosttyProvider),
        Arc::new(KittyProvider),
        Arc::new(WezTermProvider),
        Arc::new(ITerm2Provider),
        Arc::new(AlacrittyProvider),
    ];
    for provider in enabled_providers {
        assert!(
            provider.capabilities(&bare).osc8_hyperlinks,
            "{} should enable osc8_hyperlinks",
            provider.display_name()
        );
    }

    let disabled_providers: Vec<Arc<dyn TerminalAdapter>> = vec![
        Arc::new(AppleTerminalProvider),
        Arc::new(TmuxProvider),
        Arc::new(ZellijProvider),
    ];
    for provider in disabled_providers {
        assert!(
            !provider.capabilities(&truecolor_env).osc8_hyperlinks,
            "{} should keep osc8_hyperlinks conservative false",
            provider.display_name()
        );
    }

    let generic = GenericXtermProvider;
    assert!(!generic.capabilities(&bare).osc8_hyperlinks);
    assert!(generic.capabilities(&truecolor_env).osc8_hyperlinks);
    assert!(generic.capabilities(&vscode_env).osc8_hyperlinks);
}

#[test]
fn osc8_backend_full_draw_and_adjacent_links_emit_exact_open_close_sequences() {
    let overlay = ScreenLinkOverlay::new();
    overlay.replace(vec![
        ScreenLinkRun::new(0, 0, 2, "https://one.dev"),
        ScreenLinkRun::new(0, 3, 5, "mailto:hi@two.dev"),
        ScreenLinkRun::new(1, 1, 4, "https://three.dev/docs"),
    ]);

    let backend = Osc8Backend::new(SpyOscBackend::new(12, 2), overlay, true);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|f| {
            let lines = vec![
                Line::from(vec![Span::raw("one"), Span::raw("two"), Span::raw(" end")]),
                Line::from(vec![Span::raw(" docs")]),
            ];
            f.render_widget(Paragraph::new(lines), f.area());
        })
        .unwrap();

    let stream = terminal.backend().inner().stream_str();
    assert!(
        stream.contains(
            "\x1b]8;;https://one.dev\x1b\\one\x1b]8;;\x1b\\\x1b]8;;mailto:hi@two.dev\x1b\\two\x1b]8;;\x1b\\end"
        ),
        "unexpected row 0 stream: {stream:?}"
    );
    assert!(
        stream.contains("\x1b]8;;https://three.dev/docs\x1b\\docs\x1b]8;;\x1b\\"),
        "unexpected row 1 stream: {stream:?}"
    );
    assert_eq!(
        grein_tui::terminal::osc8_backend::sanitize_osc8_url("file:///tmp/main.rs#L12-L20"),
        None
    );

    // Underlying cell grid remains unaltered.
    let buf = terminal.backend().inner().inner.buffer();
    let row0: String = (0..10).map(|x| buf[(x, 0)].symbol()).collect();
    assert_eq!(row0, "onetwo end");
}

#[test]
fn osc8_backend_partial_cell_diff_handles_gaps_and_multiline_links() {
    let overlay = ScreenLinkOverlay::new();
    overlay.replace(vec![
        ScreenLinkRun::new(0, 1, 6, "https://multi.example/page"),
        ScreenLinkRun::new(1, 1, 4, "https://multi.example/page"),
    ]);

    let backend = Osc8Backend::new(SpyOscBackend::new(10, 2), overlay, true);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|f| {
            f.render_widget(Paragraph::new(" abcdef \n ghij "), f.area());
        })
        .unwrap();

    let full_stream = terminal.backend().inner().stream_str();
    // Row 0 closes before moving to row 1 even though both share the same URL.
    assert!(
        full_stream.contains("\x1b]8;;https://multi.example/page\x1b\\abcdef\x1b]8;;\x1b\\"),
        "{full_stream:?}"
    );
    assert!(
        full_stream.contains("\x1b]8;;https://multi.example/page\x1b\\ghij\x1b]8;;\x1b\\"),
        "{full_stream:?}"
    );

    terminal.backend_mut().inner_mut().stream.clear();

    // Partial diff: only change 'a' -> 'A' (col 1) and 'f' -> 'F' (col 6) on row 0, plus 'j' -> 'J' (col 4) on row 1.
    terminal
        .draw(|f| {
            f.render_widget(Paragraph::new(" AbcdeF \n ghiJ "), f.area());
        })
        .unwrap();

    let diff_stream = terminal.backend().inner().stream_str();
    assert_eq!(
        diff_stream,
        concat!(
            "\x1b]8;;https://multi.example/page\x1b\\A\x1b]8;;\x1b\\",
            "\x1b]8;;https://multi.example/page\x1b\\F\x1b]8;;\x1b\\",
            "\x1b]8;;https://multi.example/page\x1b\\J\x1b]8;;\x1b\\"
        )
    );
}

#[test]
fn osc8_backend_rejects_control_char_and_scheme_injection_in_overlay() {
    assert_eq!(
        sanitize_osc8_url("https://safe.example/a?x=1"),
        Some("https://safe.example/a?x=1")
    );
    assert_eq!(
        sanitize_osc8_url("https://evil.example/\x1b]52;c;ZGF0YQ==\x07"),
        None
    );
    assert_eq!(sanitize_osc8_url("https://evil.example/\x07"), None);
    assert_eq!(sanitize_osc8_url("https://evil.example/\r\n"), None);
    assert_eq!(sanitize_osc8_url("https://evil.example/\x7f"), None);
    assert_eq!(sanitize_osc8_url("javascript:alert(1)"), None);

    let overlay = ScreenLinkOverlay::new();
    overlay.replace(vec![
        ScreenLinkRun::new(0, 0, 3, "https://evil.example/\x1b]52;c;ZGF0YQ==\x07"),
        ScreenLinkRun::new(0, 4, 7, "javascript:alert(1)"),
        ScreenLinkRun::new(0, 8, 11, "http://ok.local:3000"),
    ]);

    let snap = overlay.snapshot();
    assert_eq!(snap.len(), 1);
    assert_eq!(snap[0].url.as_ref(), "http://ok.local:3000");

    #[derive(Clone, Default)]
    struct SharedBuf(Arc<Mutex<Vec<u8>>>);
    impl Write for SharedBuf {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    let buf = SharedBuf::default();
    let mut backend = Osc8Backend::new(CrosstermBackend::new(buf.clone()), overlay, true);
    let cells = [
        Cell::new("a"),
        Cell::new("b"),
        Cell::new("c"),
        Cell::new("d"),
        Cell::new("e"),
        Cell::new("f"),
        Cell::new("g"),
        Cell::new("h"),
        Cell::new("l"),
        Cell::new("i"),
        Cell::new("n"),
        Cell::new("k"),
    ];
    let items = cells.iter().enumerate().map(|(i, c)| (i as u16, 0u16, c));
    backend.draw(items).unwrap();
    let bytes = buf.0.lock().unwrap().clone();
    let out = String::from_utf8_lossy(&bytes).to_string();
    assert!(!out.contains("evil.example"), "{out:?}");
    assert!(!out.contains("javascript:"), "{out:?}");
    assert!(
        out.contains("\x1b]8;;http://ok.local:3000\x1b\\"),
        "{out:?}"
    );
    assert!(out.contains("\x1b]8;;\x1b\\"), "{out:?}");
}

#[test]
fn osc8_backend_disabled_passthrough_avoids_osc8_and_overlay_locks() {
    let overlay = ScreenLinkOverlay::new();
    overlay.push(ScreenLinkRun::new(0, 0, 4, "https://grein.dev"));

    let backend = Osc8Backend::new(SpyOscBackend::new(10, 1), overlay, false);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|f| {
            f.render_widget(Paragraph::new("grein"), f.area());
        })
        .unwrap();

    let spy = terminal.backend().inner();
    assert_eq!(spy.draw_calls, 1);
    assert!(!spy.stream_str().contains("\x1b]8;"));
}

#[test]
fn render_pipeline_syncs_and_clears_screen_link_overlay_across_modals() {
    let overlay = ScreenLinkOverlay::new();
    overlay.push(ScreenLinkRun::new(2, 4, 10, "https://stale.example"));
    assert!(overlay.has_runs());

    let mut app = App::new();
    app.interaction.screen_link_overlay = Some(overlay.clone());

    let mut terminal = Terminal::new(TestBackend::new(100, 30)).unwrap();
    draw_frame_mut(&mut terminal, &mut app).unwrap();
    // No markdown link ranges on the empty transcript -> stale run was cleared cleanly.
    assert!(!overlay.has_runs());
    assert!(overlay.snapshot().is_empty());

    // Blocking modal clears any pre-seeded runs too.
    overlay.push(ScreenLinkRun::new(1, 1, 5, "https://stale-again.example"));
    app.modals.active = Some(OverlayModal::Help(Default::default()));
    terminal.draw(|f| render_mut(f, &mut app)).unwrap();
    assert!(!overlay.has_runs());

    // SideQuestion (/btw) modal also runs through collect_screen_link_runs_from_meta cleanly.
    app.modals.active = Some(OverlayModal::SideQuestion(SideQuestionModal::new(
        SideQuestionContextMode::Btw,
        Some("t1".to_string()),
        "q1".to_string(),
    )));
    terminal.draw(|f| render_mut(f, &mut app)).unwrap();
    assert!(
        collect_screen_link_runs_from_meta(Rect::new(0, 0, 40, 10), 0, &[LineMeta::default()])
            .is_empty()
    );

    // Real Markdown links rendered in transcript populate ScreenLinkOverlay & emit OSC 8 via Osc8Backend.
    app.modals.active = None;
    app.thread_store.active_transcript_md =
        "## Assistant\nOpen [Grein Site](https://grein.dev) and skip [xss](javascript:alert(1)).\n"
            .to_string();
    app.render_cache.invalidate();

    let spy_backend = Osc8Backend::new(SpyOscBackend::new(100, 30), overlay.clone(), true);
    let mut osc_term = Terminal::new(spy_backend).unwrap();
    osc_term.draw(|f| render_mut(f, &mut app)).unwrap();
    let runs = overlay.snapshot();
    assert_eq!(
        runs.len(),
        1,
        "only valid https link should produce a ScreenLinkRun: {runs:?}"
    );
    assert_eq!(runs[0].url.as_ref(), "https://grein.dev");
    let emitted = osc_term.backend().inner().stream_str();
    assert!(
        emitted.contains("\x1b]8;;https://grein.dev\x1b\\"),
        "{emitted:?}"
    );
    assert!(emitted.contains("\x1b]8;;\x1b\\"), "{emitted:?}");
    assert!(!emitted.contains("javascript:"), "{emitted:?}");
}

#[test]
fn render_pipeline_clips_osc8_links_behind_active_slash_popup() {
    let overlay = ScreenLinkOverlay::new();
    let mut app = App::new();
    app.interaction.screen_link_overlay = Some(overlay.clone());

    let mut md_lines = vec!["Open [Top Link](https://grein.dev/top)".to_string()];
    for i in 1..=21 {
        md_lines.push(format!("Filler line {i}"));
    }
    md_lines.push("Open [Bottom Link](https://grein.dev/occluded)".to_string());
    app.thread_store.active_transcript_md = md_lines.join("\n");
    app.render_cache.invalidate();

    let spy_backend = Osc8Backend::new(SpyOscBackend::new(100, 30), overlay.clone(), true);
    let mut terminal = Terminal::new(spy_backend).unwrap();

    terminal.draw(|f| render_mut(f, &mut app)).unwrap();
    let before = terminal.backend().inner().stream_str();
    assert!(
        before.contains("\x1b]8;;https://grein.dev/top\x1b\\"),
        "{before:?}"
    );
    assert!(
        before.contains("\x1b]8;;https://grein.dev/occluded\x1b\\"),
        "{before:?}"
    );

    // Open slash autocomplete popup above the composer, occluding the bottom transcript rows.
    app.composer.input_buffer = "/:".to_string();
    app.composer.cursor_position = 2;
    terminal.clear().unwrap();
    terminal.backend_mut().inner_mut().stream.clear();
    terminal.draw(|f| render_mut(f, &mut app)).unwrap();

    let runs = overlay.snapshot();
    assert!(
        runs.iter()
            .any(|r| r.url.as_ref() == "https://grein.dev/top"),
        "unoccluded top link should remain in overlay: {runs:?}"
    );
    assert!(
        !runs
            .iter()
            .any(|r| r.url.as_ref() == "https://grein.dev/occluded"),
        "occluded bottom link must be clipped by slash popup: {runs:?}"
    );

    let after = terminal.backend().inner().stream_str();
    assert!(
        after.contains("\x1b]8;;https://grein.dev/top\x1b\\"),
        "{after:?}"
    );
    assert!(
        !after.contains("https://grein.dev/occluded"),
        "occluded row must emit no OSC 8 sequence for covered URL: {after:?}"
    );
}

#[test]
fn render_pipeline_clips_osc8_links_behind_sidebar_overflow_overlay() {
    let overlay = ScreenLinkOverlay::new();
    let mut app = App::new();
    app.interaction.screen_link_overlay = Some(overlay.clone());
    app.thread_store.active_thread_id = "t1".to_string();
    app.thread_store.threads = vec![ThreadItem {
        id: "t1".to_string(),
        title: "LongSidebarOverflowTitle".repeat(3),
        custom_name: None,
        anchors: Vec::new(),
    }];
    app.sync_anchors();
    app.thread_store.tree.select_index(0);
    app.ui_prefs.sidebar_layout.overflow = true;
    app.thread_store.active_transcript_md =
        "[Covered](https://grein.dev/covered)\n[Safe](https://grein.dev/safe)\n".to_string();
    app.render_cache.invalidate();

    let spy_backend = Osc8Backend::new(SpyOscBackend::new(100, 20), overlay.clone(), true);
    let mut terminal = Terminal::new(spy_backend).unwrap();

    // Unfocused sidebar does not render overflow overlay -> both links are emitted.
    terminal.draw(|f| render_mut(f, &mut app)).unwrap();
    let before = terminal.backend().inner().stream_str();
    assert!(
        before.contains("\x1b]8;;https://grein.dev/covered\x1b\\"),
        "{before:?}"
    );
    assert!(
        before.contains("\x1b]8;;https://grein.dev/safe\x1b\\"),
        "{before:?}"
    );

    // Focusing the sidebar draws the overflow overlay over row 1, clipping the covered link.
    app.set_focus(PaneFocus::Tree);
    terminal.clear().unwrap();
    terminal.backend_mut().inner_mut().stream.clear();
    terminal.draw(|f| render_mut(f, &mut app)).unwrap();

    let runs = overlay.snapshot();
    assert!(
        !runs
            .iter()
            .any(|r| r.url.as_ref() == "https://grein.dev/covered"),
        "sidebar overflow overlay must clip covered link on row 1: {runs:?}"
    );
    assert!(
        runs.iter()
            .any(|r| r.url.as_ref() == "https://grein.dev/safe"),
        "uncovered row 2 link must remain: {runs:?}"
    );
    let after = terminal.backend().inner().stream_str();
    assert!(!after.contains("https://grein.dev/covered"), "{after:?}");
    assert!(
        after.contains("\x1b]8;;https://grein.dev/safe\x1b\\"),
        "{after:?}"
    );
}

#[test]
fn subagent_inspector_populates_link_ranges_and_emits_osc8_hyperlinks() {
    let overlay = ScreenLinkOverlay::new();
    let mut app = App::new();
    app.interaction.screen_link_overlay = Some(overlay.clone());
    app.interaction.inspected_subagent = Some(("t1".to_string(), "sa-1".to_string()));
    app.apply_subagent_transcript_loaded(
        "t1",
        "sa-1",
        Some(SubagentTranscriptSnapshot {
            thread_id: "t1".to_string(),
            subagent_id: "sa-1".to_string(),
            role: "Researcher".to_string(),
            agent_type: "research".to_string(),
            model: Some("sonnet".to_string()),
            status: SubagentStatus::Completed,
            started_at_ms: 0,
            completed_at_ms: None,
            activity: None,
            has_rich_log: true,
            seq: 1,
            truncated: false,
            entries: vec![SubagentTranscriptEntry {
                kind: SubagentTranscriptEntryKind::Message,
                title: "Check [Grein](https://grein.dev/sa-title)".to_string(),
                detail: Some("Bare link https://grein.dev/sa-detail".to_string()),
                timestamp_ms: None,
            }],
        }),
    );

    let spy_backend = Osc8Backend::new(SpyOscBackend::new(100, 24), overlay.clone(), true);
    let mut terminal = Terminal::new(spy_backend).unwrap();
    terminal.draw(|f| render_mut(f, &mut app)).unwrap();

    let runs = overlay.snapshot();
    assert!(
        runs.iter()
            .any(|r| r.url.as_ref() == "https://grein.dev/sa-title"),
        "expected subagent title link in overlay: {runs:?}"
    );
    assert!(
        runs.iter()
            .any(|r| r.url.as_ref() == "https://grein.dev/sa-detail"),
        "expected subagent detail bare URL in overlay: {runs:?}"
    );
    let emitted = terminal.backend().inner().stream_str();
    assert!(
        emitted.contains("\x1b]8;;https://grein.dev/sa-title\x1b\\Grein\x1b]8;;\x1b\\"),
        "{emitted:?}"
    );
    assert!(
        emitted.contains(
            "\x1b]8;;https://grein.dev/sa-detail\x1b\\https://grein.dev/sa-detail\x1b]8;;\x1b\\"
        ),
        "{emitted:?}"
    );
}
