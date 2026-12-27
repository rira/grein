use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use grein_core::ThreadKind;
use grein_tui::app::{App, AppAction, FocusedPane};
use grein_tui::engine_port::{
    HydratedSession, HydratedThread, PtyScreenSnapshot, ThreadMeta, TuiEngineEvent,
};
use grein_tui::keymap::{BindableAction, KeyChord, Keymap};
use grein_tui::runner::{apply_engine_event, apply_hydrated_session, draw_frame_mut};
use ratatui::backend::TestBackend;
use ratatui::Terminal;

fn plain(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn ctrl(c: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL)
}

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

fn seed_app_with_collapsed_cards() -> App {
    let mut app = App::new();
    apply_hydrated_session(
        &mut app,
        &HydratedSession {
            active_thread_id: "t-agent".to_string(),
            threads: vec![
                HydratedThread {
                    id: "t-agent".to_string(),
                    title: "Main Agent".to_string(),
                    turns: Vec::new(),
                    custom_name: None,
                    agent_provider: None,
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "t-term".to_string(),
                    title: "Shell".to_string(),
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
                    thread_id: "t-agent".to_string(),
                    parent_thread_id: None,
                    inherited_turn_count: 0,
                    merged: false,
                    kind: ThreadKind::Agent,
                    cwd: Some("/tmp/repo".to_string()),
                    git_branch: Some("main".to_string()),
                    git_remote: None,
                    git_dirty: 0,
                    custom_name: None,
                    agent_provider: None,
                    workspace_root: None,
                    ..ThreadMeta::default()
                },
                ThreadMeta {
                    thread_id: "t-term".to_string(),
                    parent_thread_id: Some("t-agent".to_string()),
                    inherited_turn_count: 0,
                    merged: false,
                    kind: ThreadKind::Terminal,
                    cwd: Some("/tmp/repo".to_string()),
                    git_branch: Some("main".to_string()),
                    git_remote: None,
                    git_dirty: 0,
                    custom_name: None,
                    agent_provider: None,
                    workspace_root: None,
                    ..ThreadMeta::default()
                },
            ],
        },
    );

    apply_engine_event(
        &mut app,
        TuiEngineEvent::ToolInvoked {
            thread_id: "t-agent".to_string(),
            tool_name: "read_file".to_string(),
            tool_call_id: Some("tc-1".to_string()),
            summary: Some("src/lib.rs".to_string()),
            started_at_ms: None,
        },
    );
    apply_engine_event(
        &mut app,
        TuiEngineEvent::ToolResult {
            thread_id: "t-agent".to_string(),
            tool_name: "read_file".to_string(),
            output: "l1\nl2\nl3\nl4\nl5\nl6".to_string(),
            tool_call_id: Some("tc-1".to_string()),
            is_error: false,
            completed_at_ms: None,
        },
    );

    app.submit_composer_prompt("!seq 1 26");
    let shell_stdout = (1..=26)
        .map(|i| format!("shell-{i}"))
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    apply_engine_event(
        &mut app,
        TuiEngineEvent::ShellOutput {
            thread_id: "t-agent".to_string(),
            command: "seq 1 26".to_string(),
            stdout: shell_stdout,
            stderr: String::new(),
            exit_code: 0,
        },
    );
    app.pending_actions.clear();
    app.interaction.status_notice = None;
    app
}

#[test]
fn keymap_default_maps_ctrl_o_to_toggle_cards() {
    let km = Keymap::default();
    assert_eq!(
        km.chords_for(BindableAction::ToggleCards),
        &[KeyChord::new(KeyCode::Char('o'), KeyModifiers::CONTROL)]
    );
    assert_eq!(km.display_for(BindableAction::ToggleCards), "Ctrl+O");
    assert_eq!(km.canonical_for(BindableAction::ToggleCards), "ctrl+o");
    assert_eq!(
        km.match_write_key(ctrl('o')),
        Some(BindableAction::ToggleCards)
    );
}

#[test]
fn ctrl_o_in_composer_toggles_collapsed_tool_and_shell_cards() {
    let mut app = seed_app_with_collapsed_cards();
    let mut terminal = Terminal::new(TestBackend::new(120, 48)).unwrap();

    draw_frame_mut(&mut terminal, &mut app).unwrap();
    let initial = render_screen(&terminal);
    assert!(initial.contains("▶ ✓ read_file (src/lib.rs) · 6 lines  [Ctrl+O]"));
    assert!(initial.contains("▶ 26 lines  [Ctrl+O]"));
    assert!(!initial.contains("│ l6"));
    assert!(!initial.contains("shell-26"));

    app.set_focus(FocusedPane::Composer);
    assert!(app.handle_key_event(ctrl('o')));
    assert_eq!(
        app.interaction.status_notice.as_deref(),
        Some("Expanded tool/shell cards")
    );
    draw_frame_mut(&mut terminal, &mut app).unwrap();
    let expanded = render_screen(&terminal);
    assert!(expanded.contains("▼ ✓ read_file (src/lib.rs)"));
    assert!(expanded.contains("│ l6"));
    assert!(expanded.contains("shell-26"));

    assert!(app.handle_key_event(ctrl('o')));
    assert_eq!(
        app.interaction.status_notice.as_deref(),
        Some("Collapsed tool/shell cards")
    );
    draw_frame_mut(&mut terminal, &mut app).unwrap();
    let recollapsed = render_screen(&terminal);
    assert!(recollapsed.contains("▶ ✓ read_file (src/lib.rs) · 6 lines  [Ctrl+O]"));
    assert!(recollapsed.contains("▶ 26 lines  [Ctrl+O]"));
    assert!(!recollapsed.contains("│ l6"));
    assert!(!recollapsed.contains("shell-26"));

    app.execute_sidebar_command("bind toggle_cards f6");
    assert!(app.handle_key_event(plain(KeyCode::F(6))));
    assert_eq!(
        app.interaction.status_notice.as_deref(),
        Some("Expanded tool/shell cards")
    );
}

#[test]
fn ctrl_o_in_manage_tree_toggles_cards_while_plain_o_is_retired() {
    let mut app = seed_app_with_collapsed_cards();
    let mut terminal = Terminal::new(TestBackend::new(120, 48)).unwrap();

    app.set_focus(FocusedPane::Tree);

    assert!(app.handle_key_event(ctrl('o')));
    assert_eq!(
        app.interaction.status_notice.as_deref(),
        Some("Expanded tool/shell cards")
    );
    draw_frame_mut(&mut terminal, &mut app).unwrap();
    assert!(render_screen(&terminal).contains("│ l6"));

    // Plain 'o' in MANAGE opens QuickSwitcher; close it with Esc before toggling cards again
    app.interaction.status_notice = None;
    assert!(app.handle_key_event(plain(KeyCode::Char('o'))));
    assert_eq!(
        app.top_modal(),
        Some(grein_tui::app::ActiveModal::QuickSwitcher)
    );
    assert_eq!(app.interaction.status_notice, None);
    assert!(app.handle_key_event(plain(KeyCode::Esc)));
    assert_eq!(app.top_modal(), None);
    draw_frame_mut(&mut terminal, &mut app).unwrap();
    assert!(render_screen(&terminal).contains("│ l6"));

    assert!(app.handle_key_event(ctrl('o')));
    assert_eq!(
        app.interaction.status_notice.as_deref(),
        Some("Collapsed tool/shell cards")
    );
    draw_frame_mut(&mut terminal, &mut app).unwrap();
    assert!(!render_screen(&terminal).contains("│ l6"));
}

#[test]
fn ctrl_o_in_terminal_passes_through_to_pty_regardless_of_alt_screen() {
    let mut app = seed_app_with_collapsed_cards();
    app.switch_thread("t-term");
    assert_eq!(app.focused_pane(), FocusedPane::Terminal);

    for alternate_screen in [false, true] {
        app.thread_store.pty_screens.insert(
            "t-term".to_string(),
            PtyScreenSnapshot {
                alternate_screen,
                ..PtyScreenSnapshot::default()
            },
        );
        app.pending_actions.clear();
        app.interaction.status_notice = None;

        assert!(app.handle_key_event(ctrl('o')));
        assert_eq!(
            app.interaction.status_notice, None,
            "Ctrl+O in Terminal must not trigger ToggleCards (alternate_screen={alternate_screen})"
        );
        let pty_writes: Vec<Vec<u8>> = app
            .pending_actions
            .drain(..)
            .filter_map(|a| match a {
                AppAction::PtyWrite { thread_id, bytes } if thread_id == "t-term" => Some(bytes),
                _ => None,
            })
            .collect();
        assert_eq!(
            pty_writes,
            vec![vec![0x0f]],
            "Ctrl+O in Terminal must send \\x0f to PTY (alternate_screen={alternate_screen})"
        );
    }
}
