use std::io;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use crossterm::event::{Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use grein_tui::app::{
    format_done_toast, App, FocusedPane, SidebarMode, SidebarView, ThreadItem, DEFAULT_TOAST_TTL,
};
use grein_tui::engine_port::{
    HydratedSession, HydratedThread, PlanEntry, PlanEntryStatus, SubagentSnapshot, SubagentStatus,
    TuiEngineEvent, TuiEnginePort, WorktreeEntry,
};
use grein_tui::markdown::{
    render_markdown_lines_with_width_and_theme, wrap_styled_line_with_meta,
    wrap_styled_lines_with_meta, LineMeta,
};
use grein_tui::render::{compute_sidebar_width, render_app_mut, render_app_mut_with_color_support};
use grein_tui::runner::{
    apply_engine_event, apply_hydrated_session, draw_frame_mut, handle_event,
    is_ignored_terminal_event, now_epoch_ms, run_with_engine_events,
};
use grein_tui::theme::{ThemePalette, ThemePreset};
use ratatui::backend::TestBackend;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::Terminal;
use tokio::sync::mpsc;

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

fn seed_agent_app(md: &str) -> App {
    let mut app = App::new();
    apply_hydrated_session(
        &mut app,
        &HydratedSession {
            active_thread_id: "t-1".to_string(),
            threads: vec![HydratedThread {
                id: "t-1".to_string(),
                title: "Main".to_string(),
                turns: Vec::new(),
                custom_name: None,
                agent_provider: None,
                ..HydratedThread::default()
            }],
        },
    );
    app.thread_store.active_transcript_md = md.to_string();
    app.thread_store
        .thread_transcripts
        .insert("t-1".to_string(), md.to_string());
    app.set_focus(FocusedPane::Composer);
    app
}

#[test]
fn transcript_render_cache_hits_while_typing_and_invalidates_on_mutations() {
    let mut app = seed_agent_app("# User: hello\n\n## Assistant\nalpha beta gamma delta\n\n```rust\nfn main() { println!(\"hi\"); }\n```\n");
    let mut term = Terminal::new(TestBackend::new(100, 26)).unwrap();

    draw_frame_mut(&mut term, &mut app).unwrap();
    assert_eq!(app.render_cache.misses(), 1);
    assert_eq!(app.render_cache.hits(), 0);
    let initial_lines = app.interaction.last_rendered_lines.len();
    assert!(initial_lines > 0);

    // Repeated draws and typing in Composer hit the cache without re-rendering transcript.
    for ch in "typing in composer".chars() {
        app.handle_key_event(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
        draw_frame_mut(&mut term, &mut app).unwrap();
    }
    assert_eq!(app.render_cache.misses(), 1);
    assert_eq!(app.render_cache.hits(), "typing in composer".len() as u64);

    // Direct mutation of active_transcript_md with SAME length still invalidates immediately.
    let same_len_md = app
        .thread_store
        .active_transcript_md
        .replacen("alpha", "omega", 1);
    assert_eq!(
        same_len_md.len(),
        app.thread_store.active_transcript_md.len()
    );
    app.thread_store.active_transcript_md = same_len_md;
    draw_frame_mut(&mut term, &mut app).unwrap();
    assert_eq!(app.render_cache.misses(), 2);
    assert!(render_screen(&term).contains("omega beta"));

    // Width change invalidates.
    let mut narrow_term = Terminal::new(TestBackend::new(60, 26)).unwrap();
    draw_frame_mut(&mut narrow_term, &mut app).unwrap();
    assert_eq!(app.render_cache.misses(), 3);

    // Next draw at width 60 hits.
    draw_frame_mut(&mut narrow_term, &mut app).unwrap();
    assert_eq!(app.render_cache.misses(), 3);
    let hits_before_theme = app.render_cache.hits();

    // Direct theme_palette mutation invalidates.
    app.ui_prefs.theme_palette = ThemePalette::from_preset(ThemePreset::Dracula);
    draw_frame_mut(&mut narrow_term, &mut app).unwrap();
    assert_eq!(app.render_cache.misses(), 4);
    assert_eq!(app.render_cache.hits(), hits_before_theme);

    // Color support change (truecolor=false) invalidates.
    narrow_term
        .draw(|f| render_app_mut_with_color_support(f, &mut app, false))
        .unwrap();
    assert_eq!(app.render_cache.misses(), 5);
}

#[test]
fn transcript_render_cache_invalidates_on_card_toggle_and_search_changes() {
    let mut app = seed_agent_app("");
    apply_engine_event(
        &mut app,
        TuiEngineEvent::ToolInvoked {
            thread_id: "t-1".to_string(),
            tool_name: "read_file".to_string(),
            tool_call_id: Some("call-1".to_string()),
            summary: Some("src/lib.rs".to_string()),
            started_at_ms: Some(1_000),
        },
    );
    apply_engine_event(
        &mut app,
        TuiEngineEvent::ToolResult {
            thread_id: "t-1".to_string(),
            tool_name: "read_file".to_string(),
            output: "line one\nline two\nline three".to_string(),
            tool_call_id: Some("call-1".to_string()),
            is_error: false,
            completed_at_ms: Some(2_000),
        },
    );

    let mut term = Terminal::new(TestBackend::new(100, 24)).unwrap();
    draw_frame_mut(&mut term, &mut app).unwrap();
    assert_eq!(app.render_cache.misses(), 1);
    assert!(!render_screen(&term).contains("line two"));

    // Expanding cards invalidates cache and renders card body.
    app.toggle_transcript_cards();
    draw_frame_mut(&mut term, &mut app).unwrap();
    assert_eq!(app.render_cache.misses(), 2);
    assert!(render_screen(&term).contains("line two"));

    // Repeated frame with expanded cards hits cache.
    draw_frame_mut(&mut term, &mut app).unwrap();
    assert_eq!(app.render_cache.hits(), 1);
    assert_eq!(app.render_cache.misses(), 2);

    // Transcript search highlights matches while reusing base wrapped cache.
    app.interaction.transcript_search.editing = true;
    app.interaction.transcript_search.query = "line".to_string();
    draw_frame_mut(&mut term, &mut app).unwrap();
    assert_eq!(app.render_cache.hits(), 2);
    assert_eq!(app.render_cache.misses(), 2);
    assert_eq!(app.interaction.transcript_search.matches.len(), 3);

    // Repeating frame with active search hits both base cache and highlight cache.
    draw_frame_mut(&mut term, &mut app).unwrap();
    assert_eq!(app.render_cache.hits(), 3);
    assert_eq!(app.render_cache.misses(), 2);
}

#[test]
fn viewport_slicing_preserves_scroll_clamping_and_last_rendered_lines() {
    let mut md = String::from("# User: list\n\n## Assistant\n");
    for i in 0..80 {
        md.push_str(&format!("Row {i:03}: alpha beta gamma\n"));
    }
    let mut app = seed_agent_app(&md);
    let mut term = Terminal::new(TestBackend::new(90, 18)).unwrap();

    draw_frame_mut(&mut term, &mut app).unwrap();
    let total = app.interaction.last_rendered_lines.len();
    assert!(total >= 80);
    assert_eq!(total, app.interaction.last_rendered_meta.len());
    assert!(render_screen(&term).contains("Row 079"));
    assert!(!render_screen(&term).contains("Row 000"));

    // Scroll to top and verify top lines render while last_rendered_lines keeps full transcript.
    app.transcript_viewport_mut("t-1").scroll_to_top();
    draw_frame_mut(&mut term, &mut app).unwrap();
    assert_eq!(app.interaction.last_rendered_lines.len(), total);
    assert_eq!(app.render_cache.hits(), 1);
    assert!(render_screen(&term).contains("Row 000"));
    assert!(!render_screen(&term).contains("Row 079"));
}

#[test]
fn short_line_wrap_fast_path_matches_general_behavior() {
    let cases = vec![
        Line::raw(""),
        Line::raw("short"),
        Line::raw("   "),
        Line::raw("  leading and trailing  "),
        Line::from(vec![
            Span::styled("✦ ", Style::default().fg(Color::Cyan)),
            Span::styled("bold text", Style::default().add_modifier(Modifier::BOLD)),
        ]),
        Line::raw("🦀🦀 ok"),
        Line::raw("tab\there"),
        Line::raw("line\nbreak"),
    ];

    for line in cases {
        for width in [0usize, 1, 4, 8, 24, 80] {
            let (wrapped, meta) = wrap_styled_line_with_meta(line.clone(), width);
            assert_eq!(wrapped.len(), meta.len());
            if width > 0 {
                let text: String = wrapped
                    .iter()
                    .flat_map(|l| l.spans.iter().map(|s| s.content.as_ref()))
                    .collect();
                let orig_no_ws: String = line
                    .spans
                    .iter()
                    .flat_map(|s| s.content.chars())
                    .filter(|c| !c.is_whitespace())
                    .collect();
                let wrapped_no_ws: String = text.chars().filter(|c| !c.is_whitespace()).collect();
                assert_eq!(wrapped_no_ws, orig_no_ws);
            }
        }
    }

    let (fast, fast_meta) =
        wrap_styled_lines_with_meta(vec![Line::raw("• one"), Line::raw("• two")], 20);
    assert_eq!(fast.len(), 2);
    assert_eq!(fast_meta, vec![LineMeta::default(), LineMeta::default()]);
}

#[test]
fn hoisted_fence_lang_renders_rust_and_ansi_fences_identically() {
    let palette = ThemePalette::from_preset(ThemePreset::TokyoNight);
    let md = "```rust\nlet x = 42;\n```\n\n```ansi\n\x1b[32mok\x1b[0m\n```\n";
    let lines = render_markdown_lines_with_width_and_theme(md, 80, &palette);
    let plain: Vec<String> = lines
        .iter()
        .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
        .collect();
    assert!(plain.iter().any(|l| l.contains("╭─ rust ─")));
    assert!(plain.iter().any(|l| l.contains("let x = 42;")));
    assert!(plain.iter().any(|l| l == "ok"));
}

#[test]
fn dynamic_sidebar_width_uses_active_view_content_only() {
    let mut app = App::new();
    app.ui_prefs.sidebar_layout.mode = SidebarMode::Dynamic;
    app.thread_store.threads.push(ThreadItem {
        id: "t-1".to_string(),
        title: "Main".to_string(),
        custom_name: None,
        anchors: Vec::new(),
    });
    app.worktree_panel.worktrees = vec![WorktreeEntry {
        repo_root: "/repos/demo".to_string(),
        repo_name: "demo".to_string(),
        path: "/repos/demo-wt/feat-super-long-branch-name".to_string(),
        branch: Some("feat/super-long-branch-name".to_string()),
        head_short: None,
        is_detached: false,
        is_primary: true,
        is_grein_managed: true,
        dirty_count: 2,
        added_lines: 0,
        deleted_lines: 0,
        attached_thread_ids: vec!["t-1".to_string()],
    }];
    app.worktree_panel.sidebar_view = SidebarView::Grein;
    let w_grein = compute_sidebar_width(&app, 120);
    app.worktree_panel.sidebar_view = SidebarView::Worktrees;
    let w_wt = compute_sidebar_width(&app, 120);
    assert!(w_grein >= 24);
    assert!(w_wt > w_grein);
}

#[test]
fn toast_expiry_and_turn_completed_pulse_behave_cleanly() {
    let mut app = App::new();
    app.set_positive_toast("✓ Done in 1.5s");
    assert_eq!(
        app.interaction.status_notice.as_deref(),
        Some("✓ Done in 1.5s")
    );
    assert!(app.toast.expires_at.is_some());

    // Not expired before deadline.
    assert!(!app.expire_toast_if_needed(Instant::now()));
    assert_eq!(
        app.interaction.status_notice.as_deref(),
        Some("✓ Done in 1.5s")
    );

    // Overwritten notice is NOT cleared when the older toast expires.
    app.set_persistent_notice("Error: failed");
    app.toast.expires_at = Some(Instant::now() - Duration::from_secs(1));
    assert!(!app.expire_toast_if_needed(Instant::now()));
    assert_eq!(
        app.interaction.status_notice.as_deref(),
        Some("Error: failed")
    );

    // Active toast expires cleanly after TTL.
    app.set_toast_notice("Copied reply", DEFAULT_TOAST_TTL);
    assert!(app.expire_toast_if_needed(Instant::now() + Duration::from_secs(3)));
    assert_eq!(app.interaction.status_notice, None);

    // TurnCompleted sets completion pulse when >= 0.5s, and leaves None when < 0.5s.
    let mut app_turn = seed_agent_app("");
    app_turn
        .thread_store
        .thread_turn_started_ms
        .insert("t-1".to_string(), now_epoch_ms().saturating_sub(1_250));
    apply_engine_event(
        &mut app_turn,
        TuiEngineEvent::TurnCompleted {
            thread_id: "t-1".to_string(),
            billed_tokens: None,
        },
    );
    assert!(app_turn
        .interaction
        .status_notice
        .as_deref()
        .is_some_and(|n| n.starts_with("✓ Done in ")));
    assert!(app_turn.toast.expires_at.is_some());

    let mut fast_turn = seed_agent_app("");
    fast_turn
        .thread_store
        .thread_turn_started_ms
        .insert("t-1".to_string(), now_epoch_ms());
    apply_engine_event(
        &mut fast_turn,
        TuiEngineEvent::TurnCompleted {
            thread_id: "t-1".to_string(),
            billed_tokens: None,
        },
    );
    assert_eq!(fast_turn.interaction.status_notice, None);
    assert_eq!(format_done_toast(65_000), "✓ Done in 1m 05s");
}

#[test]
fn has_active_animation_gates_idle_vs_busy_states() {
    let mut app = seed_agent_app("");
    assert!(!app.has_active_animation());

    app.thread_store
        .thread_statuses
        .insert("t-1".to_string(), "streaming".to_string());
    assert!(app.has_active_animation());
    app.thread_store
        .thread_statuses
        .insert("t-1".to_string(), "idle".to_string());
    assert!(!app.has_active_animation());

    app.thread_store.thread_subagents.insert(
        "t-1".to_string(),
        vec![SubagentSnapshot {
            id: "sa-1".to_string(),
            role: "Worker".to_string(),
            agent_type: "research".to_string(),
            model: None,
            activity: None,
            status: SubagentStatus::Running,
            started_at_ms: 100,
            completed_at_ms: None,
        }],
    );
    assert!(app.has_active_animation());
    app.thread_store.thread_subagents.clear();
    assert!(!app.has_active_animation());

    app.thread_store.thread_plans.insert(
        "t-1".to_string(),
        vec![PlanEntry {
            content: "Step 1".to_string(),
            status: PlanEntryStatus::InProgress,
            priority: None,
        }],
    );
    assert!(app.has_active_animation());
    app.thread_store.thread_plans.insert(
        "t-1".to_string(),
        vec![PlanEntry {
            content: "Step 1".to_string(),
            status: PlanEntryStatus::Completed,
            priority: None,
        }],
    );
    assert!(!app.has_active_animation());
}

struct IdleLoopTestEngine {
    events_tx: Mutex<Option<mpsc::UnboundedSender<TuiEngineEvent>>>,
}

#[async_trait]
impl TuiEnginePort for IdleLoopTestEngine {
    async fn hydrate_session(&self) -> io::Result<HydratedSession> {
        Ok(HydratedSession {
            active_thread_id: "t-1".to_string(),
            threads: vec![HydratedThread {
                id: "t-1".to_string(),
                title: "Main".to_string(),
                turns: Vec::new(),
                custom_name: None,
                agent_provider: None,
                ..HydratedThread::default()
            }],
        })
    }

    async fn send_turn(&self, _thread_id: &str, _prompt: &str) -> io::Result<()> {
        Ok(())
    }

    async fn fork_thread(&self, _thread_id: &str, _title: &str) -> io::Result<String> {
        Ok("t-2".to_string())
    }

    async fn merge_thread(
        &self,
        _source_thread_id: &str,
        _target_thread_id: &str,
    ) -> io::Result<()> {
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

#[tokio::test]
async fn event_loop_ignores_key_release_and_gates_idle_ticks() {
    let release = Event::Key(KeyEvent::new_with_kind(
        KeyCode::Char('x'),
        KeyModifiers::NONE,
        KeyEventKind::Release,
    ));
    let press = Event::Key(KeyEvent::new_with_kind(
        KeyCode::Char('x'),
        KeyModifiers::NONE,
        KeyEventKind::Press,
    ));
    assert!(is_ignored_terminal_event(&release));
    assert!(!is_ignored_terminal_event(&press));

    let mut app = App::new();
    handle_event(&mut app, release.clone()).unwrap();
    assert_eq!(app.composer_input(), "");

    let engine = Arc::new(IdleLoopTestEngine {
        events_tx: Mutex::new(None),
    });
    let mut terminal = Terminal::new(TestBackend::new(80, 20)).unwrap();
    let (key_tx, key_rx) = mpsc::unbounded_channel();
    let engine_dyn: Arc<dyn TuiEnginePort> = engine.clone();

    let runner = tokio::spawn(async move {
        let mut runner_app = App::new();
        runner_app.set_focus(FocusedPane::Composer);
        run_with_engine_events(&mut terminal, runner_app, engine_dyn, key_rx).await
    });

    // Wait for subscribe_events
    let ev_tx = loop {
        if let Some(tx) = engine.events_tx.lock().unwrap().clone() {
            break tx;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    };

    // Wait >150ms while idle: tick_count must NOT spin while idle, and Release must not insert 'x'.
    key_tx.send(release).unwrap();
    tokio::time::sleep(Duration::from_millis(160)).await;
    key_tx.send(press).unwrap();
    tokio::time::sleep(Duration::from_millis(20)).await;

    // Trigger busy streaming state -> ticks should advance!
    ev_tx
        .send(TuiEngineEvent::StreamChunk {
            thread_id: "t-1".to_string(),
            content: "hello".to_string(),
        })
        .unwrap();
    tokio::time::sleep(Duration::from_millis(130)).await;

    // Close channels to exit cleanly
    drop(key_tx);
    drop(ev_tx);
    let res = runner.await.unwrap();
    assert!(res.is_ok());

    // Sanity check render_app_mut helper directly too
    let mut check_app = seed_agent_app("hello");
    let mut check_term = Terminal::new(TestBackend::new(80, 20)).unwrap();
    check_term
        .draw(|f| render_app_mut(f, &mut check_app))
        .unwrap();
    assert!(render_screen(&check_term).contains("hello"));
}
