use std::sync::{Arc, Mutex};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use grein_core::ThreadKind;
use grein_tui::app::{App, AppAction, FocusedPane};
use grein_tui::engine_port::{
    HydratedSession, HydratedThread, HydratedTurn, PtyCell, PtyScreenSnapshot, SubagentSnapshot,
    SubagentStatus, ThreadMeta, TuiEngineEvent,
};
use grein_tui::keymap::{BindableAction, Keymap};
use grein_tui::runner::{apply_engine_event, apply_hydrated_session, draw_frame_mut};
use grein_tui::transcript::TranscriptViewport;
use grein_tui::{ClipboardPort, TuiServices};
use ratatui::backend::TestBackend;
use ratatui::layout::Rect;
use ratatui::Terminal;

#[derive(Default)]
struct RecordingClipboard {
    copies: Mutex<Vec<String>>,
}

impl RecordingClipboard {
    fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    fn copies(&self) -> Vec<String> {
        self.copies.lock().unwrap().clone()
    }
}

impl ClipboardPort for RecordingClipboard {
    fn copy(&self, text: &str) -> Result<String, String> {
        self.copies.lock().unwrap().push(text.to_string());
        Ok("test".to_string())
    }

    fn copy_osc52_only(&self, _text: &str) -> bool {
        false
    }

    fn copy_native_only(&self, text: &str) -> Result<String, String> {
        self.copies.lock().unwrap().push(text.to_string());
        Ok("test".to_string())
    }

    fn read_clipboard(&self) -> Result<String, String> {
        Ok(String::new())
    }

    fn read_primary(&self) -> Result<String, String> {
        Ok(String::new())
    }
}

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn ctrl(c: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL)
}

fn shift(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::SHIFT)
}

fn type_str(app: &mut App, s: &str) {
    for ch in s.chars() {
        app.handle_key_event(key(KeyCode::Char(ch)));
    }
}

fn render_rect(term: &Terminal<TestBackend>, rect: Rect) -> String {
    let buf = term.backend().buffer();
    let mut out = String::new();
    for y in rect.y..(rect.y + rect.height).min(buf.area.height) {
        for x in rect.x..(rect.x + rect.width).min(buf.area.width) {
            out.push_str(buf[(x, y)].symbol());
        }
        out.push('\n');
    }
    out
}

fn render_full(term: &Terminal<TestBackend>) -> String {
    render_rect(term, term.backend().buffer().area)
}

fn build_multi_app() -> (App, Arc<RecordingClipboard>) {
    let clip = RecordingClipboard::new();
    let mut app = App::with_services(TuiServices::default().with_clipboard(clip.clone()));
    let mut long_turns = Vec::new();
    for i in 0..40 {
        long_turns.push(HydratedTurn {
            id: format!("u-{i}"),
            role: "assistant".to_string(),
            content: format!("Alpha transcript line {i:02}"),
        });
    }
    apply_hydrated_session(
        &mut app,
        &HydratedSession {
            active_thread_id: "a1".to_string(),
            threads: vec![
                HydratedThread {
                    id: "g1".to_string(),
                    title: "Backend".to_string(),
                    turns: Vec::new(),
                    custom_name: None,
                    agent_provider: None,
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "a1".to_string(),
                    title: "Agent Alpha".to_string(),
                    turns: long_turns,
                    custom_name: None,
                    agent_provider: Some("agy".to_string()),
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "a2".to_string(),
                    title: "Agent Beta".to_string(),
                    turns: vec![HydratedTurn {
                        id: "b-0".to_string(),
                        role: "assistant".to_string(),
                        content: "Beta ready".to_string(),
                    }],
                    custom_name: None,
                    agent_provider: Some("claude".to_string()),
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "s1".to_string(),
                    title: "Shell One".to_string(),
                    turns: Vec::new(),
                    custom_name: None,
                    agent_provider: None,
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
                    thread_id: "g1".to_string(),
                    kind: ThreadKind::Group,
                    ..ThreadMeta::default()
                },
                ThreadMeta {
                    thread_id: "a1".to_string(),
                    parent_thread_id: Some("g1".to_string()),
                    kind: ThreadKind::Agent,
                    cwd: Some("/repo-a/sub".to_string()),
                    workspace_root: Some("/repo-a".to_string()),
                    ..ThreadMeta::default()
                },
                ThreadMeta {
                    thread_id: "a2".to_string(),
                    parent_thread_id: Some("g1".to_string()),
                    kind: ThreadKind::Agent,
                    cwd: Some("/repo-b".to_string()),
                    workspace_root: Some("/repo-b".to_string()),
                    ..ThreadMeta::default()
                },
                ThreadMeta {
                    thread_id: "s1".to_string(),
                    parent_thread_id: Some("g1".to_string()),
                    kind: ThreadKind::Terminal,
                    cwd: Some("/repo-a".to_string()),
                    ..ThreadMeta::default()
                },
            ],
        },
    );
    app.pending_actions.clear();
    app.set_focus(FocusedPane::Composer);
    (app, clip)
}

#[test]
fn shell_only_prompt_history_in_app_composer() {
    let (mut app, _) = build_multi_app();
    app.composer.autocomplete_recent_prompts = vec![
        "explain async architecture".to_string(),
        "!cargo test --workspace".to_string(),
    ];

    type_str(&mut app, "expl");
    let prose_matches: Vec<String> = app
        .composer
        .composer_completion
        .as_ref()
        .map(|c| c.matches.iter().map(|m| m.full_text.clone()).collect())
        .unwrap_or_default();
    assert!(
        !prose_matches.contains(&"explain async architecture".to_string()),
        "prose Composer must not suggest full recent prompts: {prose_matches:?}"
    );

    app.composer.input_buffer.clear();
    app.composer.cursor_position = 0;
    type_str(&mut app, "!cargo");
    let bang_matches: Vec<String> = app
        .composer
        .composer_completion
        .as_ref()
        .map(|c| c.matches.iter().map(|m| m.full_text.clone()).collect())
        .unwrap_or_default();
    assert!(
        bang_matches.contains(&"!cargo test --workspace".to_string()),
        "inline !cmd must suggest shell prompt history: {bang_matches:?}"
    );
}

#[test]
fn at_fuzzy_file_picker_refreshes_clears_stale_and_inserts_repo_relative_path() {
    let (mut app, _) = build_multi_app();
    app.composer.last_autocomplete_cwd = Some("/repo-a/sub".to_string());
    app.composer.autocomplete_workspace_files =
        vec!["src/server.rs".to_string(), "Cargo.toml".to_string()];

    // Bare @ shows top repo files and fuzzy @srv.rs inserts @src/server.rs
    type_str(&mut app, "@");
    assert_eq!(
        app.composer
            .composer_completion
            .as_ref()
            .and_then(|c| c.active())
            .map(|s| s.full_text.as_str()),
        Some("@src/server.rs")
    );
    type_str(&mut app, "srv.rs");
    assert_eq!(
        app.composer
            .composer_completion
            .as_ref()
            .and_then(|c| c.active())
            .map(|s| s.full_text.as_str()),
        Some("@src/server.rs")
    );
    app.handle_key_event(key(KeyCode::Tab));
    assert_eq!(app.composer_input(), "@src/server.rs");

    // Switching to thread in different repo clears stale cached files immediately & fetches new cwd
    app.pending_actions.clear();
    app.switch_thread("a2");
    assert!(
        app.composer.autocomplete_workspace_files.is_empty(),
        "stale files from repo-a must clear immediately on switch to repo-b"
    );
    assert!(app.pending_actions.iter().any(|a| matches!(
        a,
        AppAction::FetchAutocompleteContext { cwd: Some(c), .. } if c == "/repo-b"
    )));

    // ThreadMetadataUpdated changing active cwd also clears stale files and fetches new cwd
    app.composer.autocomplete_workspace_files = vec!["old_b.rs".to_string()];
    app.pending_actions.clear();
    apply_engine_event(
        &mut app,
        TuiEngineEvent::ThreadMetadataUpdated {
            meta: vec![ThreadMeta {
                thread_id: "a2".to_string(),
                kind: ThreadKind::Agent,
                cwd: Some("/repo-c".to_string()),
                workspace_root: Some("/repo-c".to_string()),
                ..ThreadMeta::default()
            }],
        },
    );
    assert!(app.composer.autocomplete_workspace_files.is_empty());
    assert!(app.pending_actions.iter().any(|a| matches!(
        a,
        AppAction::FetchAutocompleteContext { cwd: Some(c), .. } if c == "/repo-c"
    )));
}

#[test]
fn split_badges_bottom_scroll_anchor_and_split_subagent_strip() {
    let (mut app, _) = build_multi_app();
    app.execute_sidebar_command(":pin a2 1");
    app.execute_sidebar_command(":pin s1 2");
    app.request_activate_thread("a1", true);

    // Ensure a1 follows bottom across Composer focus swaps and split resizes
    app.transcript_viewport_mut("a1").scroll_to_bottom();
    let mut term = Terminal::new(TestBackend::new(140, 30)).unwrap();
    draw_frame_mut(&mut term, &mut app).unwrap();

    let a1_slot = app.split.slot_for_thread("a1").unwrap();
    let a2_slot = app.split.slot_for_thread("a2").unwrap();
    let s1_slot = app.split.slot_for_thread("s1").unwrap();
    let a1_hit = app.split.hit_for_slot(a1_slot).unwrap().clone();
    let a2_hit = app.split.hit_for_slot(a2_slot).unwrap().clone();
    let s1_hit = app.split.hit_for_slot(s1_slot).unwrap().clone();
    let a1_hdr = render_rect(
        &term,
        Rect::new(
            a1_hit.outer_rect.x,
            a1_hit.outer_rect.y,
            a1_hit.outer_rect.width,
            1,
        ),
    );
    let a2_hdr = render_rect(
        &term,
        Rect::new(
            a2_hit.outer_rect.x,
            a2_hit.outer_rect.y,
            a2_hit.outer_rect.width,
            1,
        ),
    );
    let s1_hdr = render_rect(
        &term,
        Rect::new(
            s1_hit.outer_rect.x,
            s1_hit.outer_rect.y,
            s1_hit.outer_rect.width,
            1,
        ),
    );
    assert!(
        a1_hdr.contains("Stage"),
        "Stage header missing badge: {a1_hdr}"
    );
    assert!(
        a2_hdr.contains("📌") && a2_hdr.contains("#1"),
        "Pin #1 header missing badge: {a2_hdr}"
    );
    assert!(
        s1_hdr.contains("📌") && s1_hdr.contains("#2"),
        "Pin #2 header missing badge: {s1_hdr}"
    );

    // Bottom scroll anchor preserved on a1 when Composer focus swaps to a2 and back, and on resize
    assert!(app.transcript_viewport("a1").auto_scroll());
    assert!(render_rect(&term, a1_hit.outer_rect).contains("Alpha transcript line 39"));

    app.focus_split_slot(a2_slot);
    draw_frame_mut(&mut term, &mut app).unwrap();
    assert!(app.transcript_viewport("a1").auto_scroll());
    let a1_unfocused = app.split.hit_for_slot(a1_slot).unwrap().clone();
    assert!(render_rect(&term, a1_unfocused.outer_rect).contains("Alpha transcript line 39"));

    // Resize terminal smaller and swap Composer back to a1 -> still anchored at bottom
    let mut small_term = Terminal::new(TestBackend::new(110, 22)).unwrap();
    app.focus_split_slot(a1_slot);
    draw_frame_mut(&mut small_term, &mut app).unwrap();
    assert!(app.transcript_viewport("a1").auto_scroll());
    let a1_small = app.split.hit_for_slot(a1_slot).unwrap().clone();
    assert!(render_rect(&small_term, a1_small.outer_rect).contains("Alpha transcript line 39"));

    // Viewport unit invariant: shrinking max_scroll onto scroll_offset re-locks bottom anchor
    let mut vp = TranscriptViewport::new();
    vp.set_max_scroll(30);
    vp.scroll_up(5); // offset = 25, auto_scroll = false
    assert!(!vp.auto_scroll());
    vp.set_max_scroll(20); // clamped to 20 == max_scroll -> at bottom!
    assert!(vp.auto_scroll());
    vp.set_max_scroll(30); // grows back -> stays at 30!
    assert_eq!(vp.scroll_offset(), 30);

    // Split subagent strip renders inside a1's pane even after focusing a2 (strictly scoped to a1)
    app.ui_prefs.chrome_visibility.show_subagents = true;
    apply_engine_event(
        &mut app,
        TuiEngineEvent::SubagentUpdated {
            thread_id: "a1".to_string(),
            subagent: SubagentSnapshot {
                id: "sa-1".to_string(),
                role: "SplitWorker".to_string(),
                agent_type: "research".to_string(),
                model: Some("sonnet".to_string()),
                activity: Some("scanning".to_string()),
                status: SubagentStatus::Running,
                started_at_ms: 0,
                completed_at_ms: None,
            },
        },
    );
    draw_frame_mut(&mut term, &mut app).unwrap();
    let split_with_sa = render_full(&term);
    assert!(split_with_sa.contains("Subagents"), "{split_with_sa}");
    assert!(split_with_sa.contains("SplitWorker"), "{split_with_sa}");

    app.focus_split_slot(a2_slot); // a2 has 0 subagents
    draw_frame_mut(&mut term, &mut app).unwrap();
    let a1_after_focus = app.split.hit_for_slot(a1_slot).unwrap().clone();
    let a2_after_focus = app.split.hit_for_slot(a2_slot).unwrap().clone();
    let a1_pane = render_rect(&term, a1_after_focus.outer_rect);
    let a2_pane = render_rect(&term, a2_after_focus.outer_rect);
    assert!(a1_pane.contains("SplitWorker"), "{a1_pane}");
    assert!(!a2_pane.contains("SplitWorker"), "{a2_pane}");
}

#[test]
fn group_overview_scroll_zoom_toggle_and_enter_hint() {
    let (mut app, _) = build_multi_app();
    // Add many children to g1 so Group Overview overflows a small viewport
    for i in 0..20 {
        let id = format!("extra-{i:02}");
        app.thread_store.threads.push(grein_tui::app::ThreadItem {
            id: id.clone(),
            title: format!("Worker {i:02}"),
            custom_name: None,
            anchors: Vec::new(),
        });
        app.thread_store.thread_meta.insert(
            id.clone(),
            ThreadMeta {
                thread_id: id,
                parent_thread_id: Some("g1".to_string()),
                kind: ThreadKind::Agent,
                ..ThreadMeta::default()
            },
        );
    }

    app.switch_thread("g1");
    app.set_focus(FocusedPane::Tree);

    let mut term = Terminal::new(TestBackend::new(100, 18)).unwrap();
    draw_frame_mut(&mut term, &mut app).unwrap();
    let initial = render_full(&term);
    assert!(initial.contains("Group Overview"), "{initial}");
    assert_eq!(app.transcript_viewport("g1").scroll_offset(), 0);

    // Scroll down in Group Overview preview reveals Quick keys & [Enter] open/fold hint
    assert!(app.handle_key_event(ctrl('d')));
    assert!(app.handle_key_event(ctrl('d')));
    assert!(app.handle_key_event(ctrl('d')));
    draw_frame_mut(&mut term, &mut app).unwrap();
    let scrolled = render_full(&term);
    assert!(app.transcript_viewport("g1").scroll_offset() > 0);
    assert!(
        scrolled.contains("[Enter] open/fold"),
        "expected clear [Enter] open/fold hint:\n{scrolled}"
    );

    // Zoom toggle (`z`) on Group node hides sidebar without folding g1, Ctrl+G unhides without folding, z toggles cleanly
    assert!(!app.ui_prefs.sidebar_hidden);
    assert!(!app.thread_store.collapsed_threads.contains("g1"));
    assert!(app.handle_key_event(key(KeyCode::Char('z'))));
    assert!(app.ui_prefs.sidebar_hidden);
    assert!(!app.thread_store.collapsed_threads.contains("g1"));
    assert_eq!(app.focused_pane(), FocusedPane::Tree);

    assert!(app.handle_key_event(ctrl('g')));
    assert!(!app.ui_prefs.sidebar_hidden);
    assert!(!app.thread_store.collapsed_threads.contains("g1"));

    assert!(app.handle_key_event(key(KeyCode::Char('z'))));
    assert!(app.ui_prefs.sidebar_hidden);
    assert!(!app.thread_store.collapsed_threads.contains("g1"));
    assert!(app.handle_key_event(key(KeyCode::Char('z'))));
    assert!(!app.ui_prefs.sidebar_hidden);
    assert!(!app.thread_store.collapsed_threads.contains("g1"));
}

#[test]
fn completion_keys_free_ctrl_e_ctrl_y_shift_tab() {
    let km = Keymap::default();
    assert_eq!(km.match_composer_completion_key(ctrl('e')), None);
    assert_eq!(km.match_composer_completion_key(ctrl('y')), None);
    assert_eq!(
        km.match_composer_completion_key(shift(KeyCode::BackTab)),
        None
    );
    assert_eq!(
        km.match_composer_completion_key(key(KeyCode::Tab)),
        Some(BindableAction::AcceptCompletion)
    );
    assert_eq!(
        km.match_composer_completion_key(ctrl('n')),
        Some(BindableAction::NextCompletion)
    );
    assert_eq!(
        km.match_composer_completion_key(ctrl('p')),
        Some(BindableAction::PrevCompletion)
    );
    assert_eq!(
        km.match_composer_completion_key(key(KeyCode::Esc)),
        Some(BindableAction::DismissCompletion)
    );

    let (mut app, _) = build_multi_app();
    app.composer.kill_ring = "!".to_string();
    app.composer.input_buffer = "Imple tail".to_string();
    app.composer.cursor_position = 5;
    app.sync_composer_completion();
    assert!(app.composer.composer_completion.is_some());

    // Ctrl+E moves to end-of-line directly (not swallowed by completion)
    assert!(app.handle_key_event(ctrl('e')));
    assert_eq!(app.composer.cursor_position, "Imple tail".len());

    // Ctrl+Y yanks kill_ring directly (not swallowed by completion)
    assert!(app.handle_key_event(ctrl('y')));
    assert_eq!(app.composer_input(), "Imple tail!");

    // Esc dismisses active completion even if thread is busy
    app.composer.input_buffer = "Imple".to_string();
    app.composer.cursor_position = 5;
    app.sync_composer_completion();
    assert!(app.composer.composer_completion.is_some());
    app.thread_store
        .thread_statuses
        .insert("a1".to_string(), "streaming".to_string());
    app.pending_actions.clear();
    assert!(app.handle_key_event(key(KeyCode::Esc)));
    assert!(app.composer.composer_completion.is_none());
    assert!(
        app.pending_actions.is_empty(),
        "Esc must dismiss completion before CancelTurn"
    );

    // Right at end of input accepts active completion
    app.composer.composer_completion_dismissed = false;
    app.sync_composer_completion();
    assert!(app.composer.composer_completion.is_some());
    assert!(app.handle_key_event(key(KeyCode::Right)));
    assert_eq!(app.composer_input(), "Implement");
}

#[test]
fn composer_hints_slash_colon_guidance_bang_mode_and_empty_placeholders() {
    let (mut app, _) = build_multi_app();
    app.switch_thread("a2");
    app.thread_store.thread_transcripts.remove("a2");
    app.thread_store.active_transcript_md.clear();
    app.thread_store.thread_blocks.remove("a2");
    app.thread_store.thread_blocks_synced_md.remove("a2");

    // Custom keymap label dynamically reflected in empty transcript onboarding hint and empty Composer placeholder
    app.ui_prefs
        .keymap
        .bind(BindableAction::EnterManageMode, "alt+g")
        .unwrap();

    let mut term = Terminal::new(TestBackend::new(120, 26)).unwrap();
    draw_frame_mut(&mut term, &mut app).unwrap();
    let empty_screen = render_full(&term);
    assert!(
        empty_screen.contains("Alt+G"),
        "onboarding hint must read Keymap dynamically:\n{empty_screen}"
    );
    assert!(empty_screen.contains("@ for repo files"), "{empty_screen}");
    assert!(
        empty_screen.contains("Message agent... (/:)"),
        "{empty_screen}"
    );
    assert!(!empty_screen.contains("Ctrl+G nav"), "{empty_screen}");

    // !cmd mode indicator on Composer frame
    type_str(&mut app, "!git status");
    draw_frame_mut(&mut term, &mut app).unwrap();
    let bang_screen = render_full(&term);
    assert!(
        bang_screen.contains("! shell"),
        "expected ! shell mode indicator:\n{bang_screen}"
    );

    // Single /<known_command> shows /:cmd guidance in slash popup and status notice on submit
    app.composer.input_buffer.clear();
    app.composer.cursor_position = 0;
    type_str(&mut app, "/wt");
    let cands = app.slash_popup_candidates();
    assert!(
        cands
            .iter()
            .any(|c| c.command == "/:worktree" || c.command == "/:wt"),
        "expected /:worktree guidance for /wt: {cands:?}"
    );
    draw_frame_mut(&mut term, &mut app).unwrap();
    let popup_screen = render_full(&term);
    assert!(popup_screen.contains("/:"), "{popup_screen}");

    app.pending_actions.clear();
    app.submit_composer_prompt("/help");
    assert!(app
        .interaction
        .status_notice
        .as_deref()
        .is_some_and(|n| n.contains("/:help")));
}

#[test]
fn live_shell_ctrl_c_always_sigint_and_exited_shell_scroll_and_footer() {
    let (mut app, clip) = build_multi_app();
    app.switch_thread("s1");
    app.set_focus(FocusedPane::Terminal);

    let mut term = Terminal::new(TestBackend::new(120, 24)).unwrap();
    draw_frame_mut(&mut term, &mut app).unwrap();
    let inner = app.interaction.pane_rects.right_inner.unwrap();
    let mut snap = PtyScreenSnapshot {
        rows: inner.height,
        cols: inner.width,
        ..PtyScreenSnapshot::default()
    };
    snap.cells = vec![vec![PtyCell::default(); inner.width as usize]; inner.height as usize];
    for (i, ch) in "live_pty_text".chars().enumerate() {
        snap.cells[0][i].contents = ch.to_string();
    }
    app.thread_store.pty_screens.insert("s1".to_string(), snap);
    draw_frame_mut(&mut term, &mut app).unwrap();

    // Create mouse selection in live shell
    app.handle_mouse_event(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: inner.x,
        row: inner.y,
        modifiers: KeyModifiers::NONE,
    });
    app.handle_mouse_event(MouseEvent {
        kind: MouseEventKind::Drag(MouseButton::Left),
        column: inner.x + 5,
        row: inner.y,
        modifiers: KeyModifiers::NONE,
    });
    app.handle_mouse_event(MouseEvent {
        kind: MouseEventKind::Up(MouseButton::Left),
        column: inner.x + 5,
        row: inner.y,
        modifiers: KeyModifiers::NONE,
    });
    assert!(app.has_copyable_selection());
    app.pending_actions.clear();

    // Live shell Ctrl+C ALWAYS sends SIGINT (0x03), never copies selection
    assert!(app.handle_key_event(ctrl('c')));
    assert!(
        clip.copies().is_empty(),
        "Ctrl+C in live shell must not copy selection"
    );
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::PtyWrite {
            thread_id: "s1".to_string(),
            bytes: vec![0x03],
        })
    );

    // Exited shell enables scrolling (j/k/Up/Down/PgUp/PgDn/g/G) and renders footer guidance
    app.thread_store
        .pty_exit_codes
        .insert("s1".to_string(), Some(0));
    if let Some(s) = app.thread_store.pty_screens.get_mut("s1") {
        s.exited = true;
        s.exit_code = Some(0);
    }
    app.pending_actions.clear();

    for (ev, expect_positive) in [
        (key(KeyCode::Char('k')), true),
        (key(KeyCode::Up), true),
        (key(KeyCode::PageUp), true),
        (key(KeyCode::Char('g')), true),
        (key(KeyCode::Char('j')), false),
        (key(KeyCode::Down), false),
        (key(KeyCode::PageDown), false),
        (key(KeyCode::Char('G')), false),
    ] {
        assert!(app.handle_key_event(ev));
        match app.pending_actions.pop_front() {
            Some(AppAction::PtyScroll { thread_id, delta }) => {
                assert_eq!(thread_id, "s1");
                if expect_positive {
                    assert!(
                        delta > 0,
                        "expected positive PtyScroll for {ev:?}, got {delta}"
                    );
                } else {
                    assert!(
                        delta < 0,
                        "expected negative PtyScroll for {ev:?}, got {delta}"
                    );
                }
            }
            other => panic!("expected PtyScroll for {ev:?}, got {other:?}"),
        }
    }

    draw_frame_mut(&mut term, &mut app).unwrap();
    let exited_screen = render_full(&term);
    assert!(
        exited_screen.contains("[Enter] restart") && exited_screen.contains("scroll"),
        "expected exited shell footer guidance:\n{exited_screen}"
    );
}

#[test]
fn unvisited_group_preview_and_split_start_at_top_and_support_mouse_wheel() {
    let (mut app, _) = build_multi_app();
    for i in 0..20 {
        let id = format!("extra-{i:02}");
        app.thread_store.threads.push(grein_tui::app::ThreadItem {
            id: id.clone(),
            title: format!("Worker {i:02}"),
            custom_name: None,
            anchors: Vec::new(),
        });
        app.thread_store.thread_meta.insert(
            id.clone(),
            ThreadMeta {
                thread_id: id,
                parent_thread_id: Some("g1".to_string()),
                kind: ThreadKind::Agent,
                ..ThreadMeta::default()
            },
        );
    }

    // 1. Highlighting unvisited Group g1 in MANAGE (a1 remains active) must open at top (scroll_offset == 0)
    app.set_focus(FocusedPane::Tree);
    let g1_idx = app
        .thread_store
        .tree
        .nodes
        .iter()
        .position(|n| matches!(n, grein_tui::ui::tree::TreeNode::Thread(t) if t.id == "g1"))
        .expect("g1 in tree");
    app.thread_store.tree.select_index(g1_idx);

    let mut term = Terminal::new(TestBackend::new(110, 18)).unwrap();
    draw_frame_mut(&mut term, &mut app).unwrap();
    draw_frame_mut(&mut term, &mut app).unwrap();
    let preview_screen = render_full(&term);
    assert!(
        preview_screen.contains("Group Overview: Backend (Preview)"),
        "{preview_screen}"
    );
    assert_eq!(
        app.transcript_viewport("g1").scroll_offset(),
        0,
        "unvisited Group preview must stay at top on first render:\n{preview_screen}"
    );
    assert!(
        !app.transcript_viewport("g1").auto_scroll(),
        "unvisited Group viewport must initialize with auto_scroll: false"
    );

    // Mouse wheel over Group Overview preview pane scrolls g1 down and back up
    let right_inner = app.interaction.pane_rects.right_inner.unwrap();
    assert!(app.handle_mouse_event(MouseEvent {
        kind: MouseEventKind::ScrollDown,
        column: right_inner.x + 2,
        row: right_inner.y + 2,
        modifiers: KeyModifiers::NONE,
    }));
    assert_eq!(app.transcript_viewport("g1").scroll_offset(), 3);
    assert!(app.handle_mouse_event(MouseEvent {
        kind: MouseEventKind::ScrollUp,
        column: right_inner.x + 2,
        row: right_inner.y + 2,
        modifiers: KeyModifiers::NONE,
    }));
    assert_eq!(app.transcript_viewport("g1").scroll_offset(), 0);

    // 2. Previewing an unvisited overflowing Group g2 in Split view stage must also start at top and wheel-scroll
    app.thread_store.threads.push(grein_tui::app::ThreadItem {
        id: "g2".to_string(),
        title: "Frontend Group".to_string(),
        custom_name: None,
        anchors: Vec::new(),
    });
    let mut fe_meta = vec![
        ThreadMeta {
            thread_id: "g1".to_string(),
            kind: ThreadKind::Group,
            ..ThreadMeta::default()
        },
        ThreadMeta {
            thread_id: "a1".to_string(),
            parent_thread_id: Some("g1".to_string()),
            kind: ThreadKind::Agent,
            cwd: Some("/repo-a/sub".to_string()),
            workspace_root: Some("/repo-a".to_string()),
            ..ThreadMeta::default()
        },
        ThreadMeta {
            thread_id: "a2".to_string(),
            parent_thread_id: Some("g1".to_string()),
            kind: ThreadKind::Agent,
            cwd: Some("/repo-b".to_string()),
            workspace_root: Some("/repo-b".to_string()),
            ..ThreadMeta::default()
        },
        ThreadMeta {
            thread_id: "s1".to_string(),
            parent_thread_id: Some("g1".to_string()),
            kind: ThreadKind::Terminal,
            cwd: Some("/repo-a".to_string()),
            ..ThreadMeta::default()
        },
        ThreadMeta {
            thread_id: "g2".to_string(),
            kind: ThreadKind::Group,
            ..ThreadMeta::default()
        },
    ];
    for i in 0..20 {
        let id = format!("fe-{i:02}");
        app.thread_store.threads.push(grein_tui::app::ThreadItem {
            id: id.clone(),
            title: format!("FE Worker {i:02}"),
            custom_name: None,
            anchors: Vec::new(),
        });
        fe_meta.push(ThreadMeta {
            thread_id: id,
            parent_thread_id: Some("g2".to_string()),
            kind: ThreadKind::Agent,
            ..ThreadMeta::default()
        });
    }
    apply_engine_event(
        &mut app,
        TuiEngineEvent::ThreadMetadataUpdated { meta: fe_meta },
    );

    app.request_activate_thread("a1", false);
    app.execute_sidebar_command(":pin a2 1");
    app.set_focus(FocusedPane::Tree);
    let g2_idx = app
        .thread_store
        .tree
        .nodes
        .iter()
        .position(|n| matches!(n, grein_tui::ui::tree::TreeNode::Thread(t) if t.id == "g2"))
        .expect("g2 in tree");
    app.thread_store.tree.select_index(g2_idx);
    draw_frame_mut(&mut term, &mut app).unwrap();
    draw_frame_mut(&mut term, &mut app).unwrap();
    assert_eq!(
        app.transcript_viewport("g2").scroll_offset(),
        0,
        "unvisited Group in Split view must stay at top"
    );
    assert!(!app.transcript_viewport("g2").auto_scroll());

    let g2_hit = app
        .split
        .rendered_panes
        .iter()
        .find(|h| h.thread_id.as_deref() == Some("g2"))
        .expect("g2 split pane hit")
        .clone();
    assert!(app.handle_mouse_event(MouseEvent {
        kind: MouseEventKind::ScrollDown,
        column: g2_hit.outer_rect.x + 2,
        row: g2_hit.outer_rect.y + 2,
        modifiers: KeyModifiers::NONE,
    }));
    assert_eq!(app.transcript_viewport("g2").scroll_offset(), 3);
    assert!(app.handle_mouse_event(MouseEvent {
        kind: MouseEventKind::ScrollUp,
        column: g2_hit.outer_rect.x + 2,
        row: g2_hit.outer_rect.y + 2,
        modifiers: KeyModifiers::NONE,
    }));
    assert_eq!(app.transcript_viewport("g2").scroll_offset(), 0);
}
