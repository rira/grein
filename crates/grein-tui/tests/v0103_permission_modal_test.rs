use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use grein_tui::app::{App, PendingPermission};
use grein_tui::engine_port::{PermissionOption, TuiEngineEvent};
use grein_tui::runner::{apply_engine_event, draw_frame_mut};
use ratatui::backend::TestBackend;
use ratatui::Terminal;

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn key_mod(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
    KeyEvent::new(code, modifiers)
}

fn mouse(kind: MouseEventKind, column: u16, row: u16) -> MouseEvent {
    MouseEvent {
        kind,
        column,
        row,
        modifiers: KeyModifiers::NONE,
    }
}

fn render_screen(app: &mut App, w: u16, h: u16) -> String {
    let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
    draw_frame_mut(&mut terminal, app).unwrap();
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

fn sample_options() -> Vec<PermissionOption> {
    vec![
        PermissionOption {
            option_id: "opt-allow-once".to_string(),
            name: "Allow once".to_string(),
            kind: "allow_once".to_string(),
        },
        PermissionOption {
            option_id: "opt-allow-always".to_string(),
            name: "Allow always".to_string(),
            kind: "allow_always".to_string(),
        },
        PermissionOption {
            option_id: "opt-reject-once".to_string(),
            name: "Reject once".to_string(),
            kind: "reject_once".to_string(),
        },
        PermissionOption {
            option_id: "opt-reject-always".to_string(),
            name: "Reject always".to_string(),
            kind: "reject_always".to_string(),
        },
    ]
}

fn long_python_description(lines: usize) -> String {
    let body = (1..=lines)
        .map(|i| format!("print('line_{i:02}')"))
        .collect::<Vec<_>>()
        .join("\n");
    format!("run_command: python3 -c '{body}'")
}

#[test]
fn permission_modal_bounded_layout_dedup_pinned_options_and_scrolling_on_80x24() {
    let mut app = App::new();
    apply_engine_event(
        &mut app,
        TuiEngineEvent::PermissionRequested {
            request_id: "req-long".to_string(),
            description: long_python_description(50),
            thread_id: Some("trunk".to_string()),
            tool_name: Some("run_command".to_string()),
            options: sample_options(),
        },
    );

    let screen = render_screen(&mut app, 80, 24);
    let rows: Vec<&str> = screen.lines().collect();
    assert_eq!(rows.len(), 24);
    assert!(
        !rows[0].contains("Permission Required"),
        "modal must stay bounded below top edge:\n{screen}"
    );
    assert!(
        !rows[23].contains('╰') && !rows[23].contains("Allow once"),
        "modal must not overwrite bottom status bar:\n{screen}"
    );
    assert!(screen.contains("Permission Required"), "{screen}");
    assert!(screen.contains("Tool: run_command"), "{screen}");
    assert!(
        !screen.contains("run_command: "),
        "duplicate leading tool prefix must be stripped:\n{screen}"
    );
    assert!(screen.contains("python3 -c 'print('line_01')"), "{screen}");
    assert!(screen.contains("1. Allow once"), "{screen}");
    assert!(screen.contains("2. Allow always"), "{screen}");
    assert!(screen.contains("3. Reject once (Deny once)"), "{screen}");
    assert!(
        screen.contains("4. Reject always (Deny always)"),
        "{screen}"
    );
    assert!(
        !screen.contains("(allow_once)") && !screen.contains("(reject_once)"),
        "raw snake_case option kinds must be humanized:\n{screen}"
    );
    assert!(
        screen.contains("[y] Allow once · [a] Always · [t] Thread · [n] Deny"),
        "{screen}"
    );
    assert!(
        screen.contains("PgUp/PgDn/wheel"),
        "scroll indicator should appear on bottom border:\n{screen}"
    );
    assert!(app.modals.permission_max_scroll > 0);
    assert_eq!(app.modals.permission_scroll_offset, 0);

    // Stray mouse click inside or outside modal must not auto-deny/close
    assert!(!app.handle_mouse_event(mouse(MouseEventKind::Down(MouseButton::Left), 40, 12)));
    assert!(app.active_permission().is_some());

    // PageDown (+8), Ctrl+D (+8), Shift+Down (+1)
    app.handle_key_event(key(KeyCode::PageDown));
    assert_eq!(app.modals.permission_scroll_offset, 8);
    app.handle_key_event(key_mod(KeyCode::Char('d'), KeyModifiers::CONTROL));
    assert_eq!(app.modals.permission_scroll_offset, 16);
    app.handle_key_event(key_mod(KeyCode::Down, KeyModifiers::SHIFT));
    assert_eq!(app.modals.permission_scroll_offset, 17);

    let scrolled = render_screen(&mut app, 80, 24);
    assert!(scrolled.contains("print('line_18')"), "{scrolled}");
    assert!(!scrolled.contains("print('line_01')"), "{scrolled}");
    assert!(scrolled.contains("1. Allow once"), "{scrolled}");
    assert!(
        scrolled.contains("[y] Allow once · [a] Always · [t] Thread · [n] Deny"),
        "{scrolled}"
    );

    // Mouse wheel down (+3) and up (-3)
    assert!(app.handle_mouse_event(mouse(MouseEventKind::ScrollDown, 40, 12)));
    assert_eq!(app.modals.permission_scroll_offset, 20);
    assert!(app.handle_mouse_event(mouse(MouseEventKind::ScrollUp, 40, 12)));
    assert_eq!(app.modals.permission_scroll_offset, 17);

    // Shift+Up (-1), PageUp (-8), Ctrl+U (-8)
    app.handle_key_event(key_mod(KeyCode::Up, KeyModifiers::SHIFT));
    assert_eq!(app.modals.permission_scroll_offset, 16);
    app.handle_key_event(key(KeyCode::PageUp));
    assert_eq!(app.modals.permission_scroll_offset, 8);
    app.handle_key_event(key_mod(KeyCode::Char('u'), KeyModifiers::CONTROL));
    assert_eq!(app.modals.permission_scroll_offset, 0);

    // Ctrl+F (+16), Ctrl+B (-16), End, Home
    app.handle_key_event(key_mod(KeyCode::Char('f'), KeyModifiers::CONTROL));
    assert_eq!(app.modals.permission_scroll_offset, 16);
    app.handle_key_event(key_mod(KeyCode::Char('b'), KeyModifiers::CONTROL));
    assert_eq!(app.modals.permission_scroll_offset, 0);
    app.handle_key_event(key(KeyCode::End));
    assert_eq!(
        app.modals.permission_scroll_offset,
        app.modals.permission_max_scroll
    );
    let at_bottom = render_screen(&mut app, 80, 24);
    assert!(at_bottom.contains("print('line_50')"), "{at_bottom}");
    assert!(
        at_bottom.contains("4. Reject always (Deny always)"),
        "{at_bottom}"
    );
    app.handle_key_event(key(KeyCode::Home));
    assert_eq!(app.modals.permission_scroll_offset, 0);
}

#[test]
fn permission_modal_empty_options_allows_plain_up_down_jk_scrolling() {
    let mut app = App::new();
    let mut perm = PendingPermission::simple("req-empty-opts", long_python_description(30));
    perm.tool_name = Some("run_command".to_string());
    app.push_permission(perm);

    let _ = render_screen(&mut app, 80, 24);
    assert!(app.modals.permission_max_scroll > 0);
    assert_eq!(app.modals.permission_scroll_offset, 0);

    app.handle_key_event(key(KeyCode::Down));
    app.handle_key_event(key(KeyCode::Char('j')));
    assert_eq!(app.modals.permission_scroll_offset, 2);
    app.handle_key_event(key(KeyCode::Up));
    app.handle_key_event(key(KeyCode::Char('k')));
    assert_eq!(app.modals.permission_scroll_offset, 0);
}

#[test]
fn permission_modal_queue_advance_resets_scroll_offset() {
    let mut app = App::new();
    apply_engine_event(
        &mut app,
        TuiEngineEvent::PermissionRequested {
            request_id: "req-1".to_string(),
            description: long_python_description(40),
            thread_id: Some("trunk".to_string()),
            tool_name: Some("run_command".to_string()),
            options: sample_options(),
        },
    );
    apply_engine_event(
        &mut app,
        TuiEngineEvent::PermissionRequested {
            request_id: "req-2".to_string(),
            description: long_python_description(30),
            thread_id: Some("trunk".to_string()),
            tool_name: Some("run_command".to_string()),
            options: sample_options(),
        },
    );

    let _ = render_screen(&mut app, 80, 24);
    assert!(app.modals.permission_max_scroll > 0);
    app.handle_key_event(key(KeyCode::PageDown));
    assert_eq!(app.modals.permission_scroll_offset, 8);

    // Approve first permission -> advancing to req-2 resets scroll state immediately
    app.expire_active_permission_grace_for_test();
    app.handle_key_event(key(KeyCode::Char('y')));
    assert_eq!(
        app.active_permission().map(|p| p.request_id.as_str()),
        Some("req-2")
    );
    assert_eq!(app.modals.permission_scroll_offset, 0);
    assert_eq!(app.modals.permission_max_scroll, 0);

    let screen_2 = render_screen(&mut app, 80, 24);
    assert!(screen_2.contains("print('line_01')"), "{screen_2}");
    assert_eq!(app.modals.permission_scroll_offset, 0);
}

#[test]
fn permission_modal_tiny_terminals_never_panic_and_keep_footer_visible() {
    for (w, h) in [(80, 8), (30, 6), (0, 0)] {
        let mut app = App::new();
        apply_engine_event(
            &mut app,
            TuiEngineEvent::PermissionRequested {
                request_id: format!("req-{w}x{h}"),
                description: long_python_description(40),
                thread_id: Some("trunk".to_string()),
                tool_name: Some("run_command".to_string()),
                options: sample_options(),
            },
        );
        // Move selected_idx to last option to verify option windowing on tiny height
        app.handle_key_event(key(KeyCode::Down));
        app.handle_key_event(key(KeyCode::Down));
        app.handle_key_event(key(KeyCode::Down));

        let screen = render_screen(&mut app, w, h);
        if w >= 30 && h >= 6 {
            assert!(
                screen.contains("[y] Allow once"),
                "footer start must be visible on {w}x{h}:\n{screen}"
            );
            assert!(
                screen.contains("Deny"),
                "footer end must be visible on {w}x{h}:\n{screen}"
            );
        }
        if w == 80 && h == 8 {
            assert!(
                screen.contains("4. Reject always"),
                "selected option must remain visible via windowing on 80x8:\n{screen}"
            );
        }
    }
}

#[test]
fn permission_modal_strips_case_insensitive_and_space_tool_prefixes_cleanly() {
    let mut app = App::new();
    let mut p1 = PendingPermission::simple("r1", "Run_Command: echo hello");
    p1.tool_name = Some("run_command".to_string());
    app.push_permission(p1);
    let s1 = render_screen(&mut app, 80, 24);
    assert!(s1.contains("Tool: run_command"), "{s1}");
    assert!(!s1.contains("Run_Command:"), "{s1}");
    assert!(s1.contains("echo hello"), "{s1}");

    let mut app2 = App::new();
    let mut p2 = PendingPermission::simple("r2", "run_command echo world");
    p2.tool_name = Some("run_command".to_string());
    app2.push_permission(p2);
    let s2 = render_screen(&mut app2, 80, 24);
    assert!(s2.contains("Tool: run_command"), "{s2}");
    assert!(!s2.contains("run_command echo"), "{s2}");
    assert!(s2.contains("echo world"), "{s2}");

    let mut app3 = App::new();
    let mut p3 = PendingPermission::simple("r3", "run_command_extra: keep_me");
    p3.tool_name = Some("run_command".to_string());
    app3.push_permission(p3);
    let s3 = render_screen(&mut app3, 80, 24);
    assert!(s3.contains("run_command_extra: keep_me"), "{s3}");

    let mut app4 = App::new();
    let mut p4 = PendingPermission::simple("r4", "run_command: ");
    p4.tool_name = Some("run_command".to_string());
    app4.push_permission(p4);
    let s4 = render_screen(&mut app4, 80, 24);
    assert!(s4.contains("Tool: run_command"), "{s4}");
    assert!(!s4.contains("run_command:"), "{s4}");
}
