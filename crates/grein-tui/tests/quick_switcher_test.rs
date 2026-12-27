use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use grein_core::ThreadKind;
use grein_tui::app::{ActiveModal, App, AppAction, FocusedPane, QuickSwitcherKind, UnreadBadge};
use grein_tui::engine_port::{
    HydratedSession, HydratedThread, PtyScreenSnapshot, ThreadMeta, TuiEngineEvent,
};
use grein_tui::keymap::{BindableAction, KeyChord};
use grein_tui::render::render_app_mut;
use grein_tui::runner::{apply_engine_event, apply_hydrated_session};
use grein_tui::split::{SlotAssignment, SlotId, SplitLayout};
use ratatui::backend::TestBackend;
use ratatui::style::Modifier;
use ratatui::Terminal;

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn ctrl(ch: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(ch), KeyModifiers::CONTROL)
}

fn ctrl_shift_o() -> KeyEvent {
    KeyEvent::new(
        KeyCode::Char('o'),
        KeyModifiers::CONTROL | KeyModifiers::SHIFT,
    )
}

fn alt_enter() -> KeyEvent {
    KeyEvent::new(KeyCode::Enter, KeyModifiers::ALT)
}

fn type_str(app: &mut App, text: &str) {
    for ch in text.chars() {
        assert!(app.handle_key_event(key(KeyCode::Char(ch))));
    }
}

fn render_screen(app: &mut App, width: u16, height: u16) -> (Terminal<TestBackend>, String) {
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
    (terminal, out)
}

fn build_switcher_test_app() -> App {
    let mut app = App::new();
    apply_hydrated_session(
        &mut app,
        &HydratedSession {
            active_thread_id: "a1".to_string(),
            threads: vec![
                HydratedThread {
                    id: "g1".to_string(),
                    title: "Backend".to_string(),
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "a1".to_string(),
                    title: "Auth Refactor".to_string(),
                    agent_provider: Some("claude".to_string()),
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "a2".to_string(),
                    title: "Cache Polish".to_string(),
                    agent_provider: Some("agy".to_string()),
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "t1".to_string(),
                    title: "Terminal".to_string(),
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "a3".to_string(),
                    title: "Deploy Pipeline".to_string(),
                    custom_name: Some("Ops".to_string()),
                    agent_provider: Some("claude".to_string()),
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
                    parent_thread_id: None,
                    kind: ThreadKind::Group,
                    ..ThreadMeta::default()
                },
                ThreadMeta {
                    thread_id: "a1".to_string(),
                    parent_thread_id: Some("g1".to_string()),
                    kind: ThreadKind::Agent,
                    cwd: Some("/repos/acme-api".to_string()),
                    workspace_root: Some("/repos/acme-api".to_string()),
                    git_remote: Some("acme/api".to_string()),
                    git_branch: Some("feat/auth".to_string()),
                    agent_provider: Some("claude".to_string()),
                    ..ThreadMeta::default()
                },
                ThreadMeta {
                    thread_id: "a2".to_string(),
                    parent_thread_id: Some("g1".to_string()),
                    kind: ThreadKind::Agent,
                    cwd: Some("/repos/acme-web".to_string()),
                    workspace_root: Some("/repos/acme-web".to_string()),
                    git_remote: Some("acme/web".to_string()),
                    git_branch: Some("fix/cache".to_string()),
                    agent_provider: Some("agy".to_string()),
                    ..ThreadMeta::default()
                },
                ThreadMeta {
                    thread_id: "t1".to_string(),
                    parent_thread_id: Some("a1".to_string()),
                    kind: ThreadKind::Terminal,
                    cwd: Some("/repos/acme-api".to_string()),
                    git_branch: Some("feat/auth".to_string()),
                    ..ThreadMeta::default()
                },
                ThreadMeta {
                    thread_id: "a3".to_string(),
                    parent_thread_id: None,
                    kind: ThreadKind::Agent,
                    cwd: Some("/repos/infra".to_string()),
                    workspace_root: Some("/repos/infra".to_string()),
                    git_remote: Some("acme/infra".to_string()),
                    git_branch: Some("main".to_string()),
                    custom_name: Some("Ops".to_string()),
                    agent_provider: Some("claude".to_string()),
                    ..ThreadMeta::default()
                },
            ],
        },
    );
    app.thread_store
        .pty_screens
        .insert("t1".to_string(), PtyScreenSnapshot::default());
    app.pending_actions.clear();
    app
}

#[test]
fn ctrl_shift_o_and_switch_command_open_across_modes_while_ctrl_o_keeps_toggling_cards() {
    let mut app = build_switcher_test_app();

    // 1. WRITE · AGENT: Ctrl+O toggles cards cleanly, Ctrl+Shift+O opens QuickSwitcher
    app.set_focus(FocusedPane::Composer);
    app.interaction.status_notice = None;
    assert!(app.handle_key_event(ctrl('o')));
    assert!(
        matches!(
            app.interaction.status_notice.as_deref(),
            Some(
                "Expanded tool/shell cards"
                    | "Collapsed tool/shell cards"
                    | "No collapsible tool/shell cards"
            )
        ),
        "Ctrl+O must still toggle cards: {:?}",
        app.interaction.status_notice
    );
    assert_eq!(app.top_modal(), None);

    assert!(app.handle_key_event(ctrl_shift_o()));
    assert_eq!(app.top_modal(), Some(ActiveModal::QuickSwitcher));
    assert!(app.handle_key_event(key(KeyCode::Esc)));
    assert_eq!(app.top_modal(), None);

    // 2. WRITE · SHELL: Ctrl+Shift+O opens QuickSwitcher globally without leaking to PTY
    app.switch_thread("t1");
    app.set_focus(FocusedPane::Terminal);
    app.pending_actions.clear();
    assert!(app.handle_key_event(ctrl_shift_o()));
    assert_eq!(app.top_modal(), Some(ActiveModal::QuickSwitcher));
    assert!(
        !app.pending_actions
            .iter()
            .any(|a| matches!(a, AppAction::PtyWrite { .. })),
        "Ctrl+Shift+O must not pass through to PTY"
    );
    assert!(app.handle_key_event(key(KeyCode::Esc)));
    assert_eq!(app.top_modal(), None);

    // Confirm Ctrl+O in Terminal still passes through to PTY (not ToggleCards)
    app.interaction.status_notice = None;
    assert!(app.handle_key_event(ctrl('o')));
    assert_eq!(app.interaction.status_notice, None);
    assert!(app
        .pending_actions
        .iter()
        .any(|a| matches!(a, AppAction::PtyWrite { .. })));

    // 3. MANAGE mode: Ctrl+Shift+O opens QuickSwitcher
    app.set_focus(FocusedPane::Tree);
    assert!(app.handle_key_event(ctrl_shift_o()));
    assert_eq!(app.top_modal(), Some(ActiveModal::QuickSwitcher));
    assert!(app.handle_key_event(ctrl('c')));
    assert_eq!(app.top_modal(), None);

    // 4. :switch / :go / :jump commands open QuickSwitcher
    assert!(app.execute_slash_command("/switch", false));
    assert_eq!(app.top_modal(), Some(ActiveModal::QuickSwitcher));
    assert!(app.handle_key_event(key(KeyCode::Esc)));

    assert!(app.execute_slash_command("/go feat auth", false));
    assert_eq!(app.top_modal(), Some(ActiveModal::QuickSwitcher));
    assert_eq!(app.quick_switcher().unwrap().query, "feat auth");
    assert!(app.handle_key_event(key(KeyCode::Esc)));

    assert!(app.execute_slash_command("/jump", false));
    assert_eq!(app.top_modal(), Some(ActiveModal::QuickSwitcher));
}

#[test]
fn multi_token_fuzzy_matching_scores_title_and_metadata_with_positions() {
    let mut app = build_switcher_test_app();
    app.open_quick_switcher();

    // Empty query returns all 5 items in tree order
    {
        let modal = app.quick_switcher().unwrap();
        let all = modal.filtered_matches();
        assert_eq!(all.len(), 5);
        assert_eq!(
            all.iter()
                .map(|m| m.item.thread_id.as_str())
                .collect::<Vec<_>>(),
            vec!["g1", "a1", "t1", "a2", "a3"]
        );
    }

    // Multi-token AND query: "feat auth" matches a1 (branch feat/auth + title Auth Refactor)
    // and t1 (branch feat/auth + workspace? Wait: t1 title is /repos/acme-api or ~/..., no "auth" in t1 title,
    // wait: t1 branch is "feat/auth" which contains both "feat" and "auth"!).
    // Primary title match ("Auth Refactor" on a1) must outrank branch-only match (t1).
    type_str(&mut app, "feat auth");
    {
        let modal = app.quick_switcher().unwrap();
        let matches = modal.filtered_matches();
        let ids: Vec<&str> = matches.iter().map(|m| m.item.thread_id.as_str()).collect();
        assert_eq!(ids, vec!["a1", "t1"]);
        assert_eq!(matches[0].title_positions, vec![0, 1, 2, 3]);
        assert_eq!(matches[0].branch_positions, vec![0, 1, 2, 3]);
    }

    // Clear with Ctrl+U and match by kind "shell"
    assert!(app.handle_key_event(ctrl('u')));
    assert_eq!(app.quick_switcher().unwrap().query, "");
    type_str(&mut app, "shell");
    {
        let modal = app.quick_switcher().unwrap();
        let matches = modal.filtered_matches();
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0].item.thread_id, "t1");
        assert_eq!(matches[0].item.kind, QuickSwitcherKind::Terminal);
    }

    // Match by provider + title token: "agy cache"
    assert!(app.handle_key_event(ctrl('w')));
    type_str(&mut app, "agy cache");
    {
        let modal = app.quick_switcher().unwrap();
        let matches = modal.filtered_matches();
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0].item.thread_id, "a2");
        assert_eq!(matches[0].provider_positions, vec![0, 1, 2]);
        assert_eq!(matches[0].title_positions, vec![0, 1, 2, 3, 4]);
    }
}

#[test]
fn enter_switches_thread_and_focuses_pinned_split_pane_without_duplicating_stage() {
    let mut app = build_switcher_test_app();
    app.set_focus(FocusedPane::Composer);

    // Single-pane: switch to Terminal t1 via quick switcher
    assert!(app.handle_key_event(ctrl_shift_o()));
    type_str(&mut app, "shell");
    assert!(app.handle_key_event(key(KeyCode::Enter)));
    assert_eq!(app.top_modal(), None);
    assert_eq!(app.active_thread_id(), "t1");
    assert_eq!(app.focused_pane(), FocusedPane::Terminal);

    // Split-screen: active stage = a1, pin a2 into Slot2
    app.switch_thread("a1");
    app.split.active_stage = Some("a1".to_string());
    app.split
        .pin_with_assignment(
            "a2",
            SlotAssignment {
                layout: SplitLayout::TwoEqual,
                stage_slot: 0,
                pin_slot: 1,
            },
        )
        .unwrap();
    app.split.focus_slot(SlotId::Slot1);
    app.switch_thread("a1");
    assert_eq!(app.split.focused_pane, SlotId::Slot1);
    assert_eq!(app.split.active_stage.as_deref(), Some("a1"));

    // Switch to already-pinned a2 via QuickSwitcher -> focuses Slot2 without replacing active_stage
    assert!(app.handle_key_event(ctrl_shift_o()));
    type_str(&mut app, "cache");
    assert!(app.handle_key_event(key(KeyCode::Enter)));
    assert_eq!(app.top_modal(), None);
    assert_eq!(app.active_thread_id(), "a2");
    assert_eq!(app.split.focused_pane, SlotId::Slot2);
    assert_eq!(app.split.active_stage.as_deref(), Some("a1"));
    assert_eq!(app.focused_pane(), FocusedPane::Composer);

    // Switch to unpinned a3 -> updates active_stage to a3 and focuses Slot1, keeping a2 pinned in Slot2
    assert!(app.handle_key_event(ctrl_shift_o()));
    type_str(&mut app, "ops");
    assert!(app.handle_key_event(key(KeyCode::Enter)));
    assert_eq!(app.active_thread_id(), "a3");
    assert_eq!(app.split.focused_pane, SlotId::Slot1);
    assert_eq!(app.split.active_stage.as_deref(), Some("a3"));
    assert_eq!(app.split.pinned_slot_for_thread("a2"), Some(SlotId::Slot2));
}

#[test]
fn alt_enter_pins_unpins_and_enforces_group_and_max_three_pin_guards() {
    let mut app = build_switcher_test_app();

    // 1. Alt+Enter on unpinned agent a2 opens PinSlotPickerModal
    app.open_quick_switcher_with_query("cache");
    assert!(app.handle_key_event(alt_enter()));
    assert_eq!(app.top_modal(), Some(ActiveModal::PinSlotPicker));
    assert_eq!(app.pin_slot_picker().unwrap().target_thread_id, "a2");
    // Confirm pin
    assert!(app.handle_key_event(key(KeyCode::Enter)));
    assert_eq!(app.top_modal(), None);
    assert!(app.split.is_pinned("a2"));

    // 2. Alt+Enter on already-pinned a2 unpins immediately
    app.open_quick_switcher_with_query("cache");
    assert!(app.handle_key_event(alt_enter()));
    assert_eq!(app.top_modal(), None);
    assert!(!app.split.is_pinned("a2"));

    // 3. Alt+Enter on Group g1 shows group guard notice
    app.open_quick_switcher_with_query("backend");
    assert!(app.handle_key_event(alt_enter()));
    assert_eq!(app.top_modal(), None);
    assert!(app
        .interaction
        .status_notice
        .as_deref()
        .unwrap_or("")
        .contains("Cannot pin group folders"));

    // 4. Max-3 pins guard
    app.split.pinned = vec!["a1".to_string(), "a2".to_string(), "t1".to_string()];
    app.open_quick_switcher_with_query("ops");
    assert!(app.handle_key_event(alt_enter()));
    assert_eq!(app.top_modal(), None);
    assert!(app
        .interaction
        .status_notice
        .as_deref()
        .unwrap_or("")
        .contains("Cannot pin more than 3 panes"));
}

#[test]
fn esc_navigation_rebind_and_modal_rendering_badges_work_cleanly() {
    let mut app = build_switcher_test_app();

    // Set badges, running status, and pin so all glyphs render
    app.thread_store
        .thread_statuses
        .insert("a1".to_string(), "streaming".to_string());
    app.mark_unread_badge("a2", UnreadBadge::Completed);
    app.mark_unread_badge("t1", UnreadBadge::Attention);
    app.split
        .pin_with_assignment(
            "a2",
            SlotAssignment {
                layout: SplitLayout::TwoEqual,
                stage_slot: 0,
                pin_slot: 1,
            },
        )
        .unwrap();

    // Open modal and render empty-query view
    assert!(app.handle_key_event(ctrl_shift_o()));
    let (_term, screen) = render_screen(&mut app, 110, 30);
    assert!(screen.contains("ᛇ Switch Thread / Shell"), "{screen}");
    assert!(screen.contains("5/5"), "{screen}");
    assert!(
        screen.contains("type title, branch, repo, agent, shell..."),
        "{screen}"
    );
    assert!(
        screen.contains("Enter switch · Tab / Alt+↵ pin · Esc close"),
        "{screen}"
    );
    assert!(screen.contains("✦"), "{screen}");
    assert!(screen.contains(">_"), "{screen}");
    assert!(screen.contains("▸"), "{screen}");
    assert!(screen.contains("📌"), "{screen}");
    assert!(screen.contains("●"), "{screen}");
    assert!(screen.contains("✓"), "{screen}");
    assert!(screen.contains("!"), "{screen}");
    assert!(screen.contains("[claude]"), "{screen}");
    assert!(screen.contains("⎇ feat/auth"), "{screen}");

    // Navigate with Down / Ctrl+N / Up / Ctrl+P
    assert!(app.handle_key_event(key(KeyCode::Down)));
    assert_eq!(app.quick_switcher().unwrap().selected_idx, 1);
    assert!(app.handle_key_event(ctrl('n')));
    assert_eq!(app.quick_switcher().unwrap().selected_idx, 2);
    assert!(app.handle_key_event(ctrl('p')));
    assert_eq!(app.quick_switcher().unwrap().selected_idx, 1);
    assert!(app.handle_key_event(key(KeyCode::Up)));
    assert_eq!(app.quick_switcher().unwrap().selected_idx, 0);
    // Wrap backwards from 0 -> 4
    assert!(app.handle_key_event(key(KeyCode::Up)));
    assert_eq!(app.quick_switcher().unwrap().selected_idx, 4);

    // Filter to 1 item and check counter + underlined highlight on matched title chars
    type_str(&mut app, "cache");
    let (term_filtered, screen_filtered) = render_screen(&mut app, 110, 30);
    assert!(screen_filtered.contains("1/5"), "{screen_filtered}");
    assert!(
        screen_filtered.contains("Cache Polish"),
        "{screen_filtered}"
    );
    let buf = term_filtered.backend().buffer();
    let mut found_underlined_c = false;
    for y in 0..buf.area.height {
        for x in 0..buf.area.width {
            let cell = &buf[(x, y)];
            if cell.symbol() == "C" && cell.modifier.contains(Modifier::UNDERLINED) {
                found_underlined_c = true;
            }
        }
    }
    assert!(
        found_underlined_c,
        "Matched query characters should be underlined in rendered quick switcher row"
    );

    // Esc closes without switching active_thread_id
    assert!(app.handle_key_event(key(KeyCode::Esc)));
    assert_eq!(app.top_modal(), None);
    assert_eq!(app.active_thread_id(), "a1");

    // :bind quick_switch ctrl+k overrides default chord cleanly
    assert!(app.execute_slash_command("/bind quick_switch ctrl+k", false));
    assert_eq!(
        app.ui_prefs.keymap.chords_for(BindableAction::QuickSwitch),
        &[KeyChord::new(KeyCode::Char('k'), KeyModifiers::CONTROL)]
    );
    app.set_focus(FocusedPane::Composer);
    assert!(!app.handle_key_event(ctrl_shift_o()));
    assert_eq!(app.top_modal(), None);
    assert!(app.handle_key_event(ctrl('k')));
    assert_eq!(app.top_modal(), Some(ActiveModal::QuickSwitcher));
}

#[test]
fn cursor_editing_paging_and_workspace_matching_work_cleanly() {
    let mut app = build_switcher_test_app();
    app.open_quick_switcher();

    // PageDown / PageUp clamp cleanly across items
    assert!(app.handle_key_event(key(KeyCode::PageDown)));
    assert_eq!(app.quick_switcher().unwrap().selected_idx, 4);
    assert!(app.handle_key_event(key(KeyCode::PageUp)));
    assert_eq!(app.quick_switcher().unwrap().selected_idx, 0);

    // Cursor editing: type "acme/wb", move left, insert 'e' -> "acme/web"
    type_str(&mut app, "acme/wb");
    assert_eq!(app.quick_switcher().unwrap().filtered_matches().len(), 1);
    assert!(app.handle_key_event(key(KeyCode::Left)));
    type_str(&mut app, "e");
    assert_eq!(app.quick_switcher().unwrap().query, "acme/web");
    {
        let modal = app.quick_switcher().unwrap();
        let matches = modal.filtered_matches();
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0].item.thread_id, "a2");
        assert!(!matches[0].workspace_positions.is_empty());
    }

    // Home + Delete removes 'a' -> "cme/web"; End + Backspace removes 'b' -> "cme/we"
    assert!(app.handle_key_event(key(KeyCode::Home)));
    assert!(app.handle_key_event(key(KeyCode::Delete)));
    assert_eq!(app.quick_switcher().unwrap().query, "cme/web");
    assert!(app.handle_key_event(key(KeyCode::End)));
    assert!(app.handle_key_event(key(KeyCode::Backspace)));
    assert_eq!(app.quick_switcher().unwrap().query, "cme/we");
}

#[test]
fn alt_o_and_ctrl_g_o_open_quick_switcher_across_views_without_breaking_inline_inputs() {
    use grein_tui::app::SidebarView;
    use grein_tui::engine_port::WorktreeEntry;

    let mut app = build_switcher_test_app();
    app.worktree_panel.worktrees = vec![WorktreeEntry {
        path: "/repos/acme-api".to_string(),
        repo_root: "/repos/acme-api".to_string(),
        repo_name: "acme-api".to_string(),
        branch: Some("feat/auth".to_string()),
        head_short: Some("abc1234".to_string()),
        is_primary: true,
        is_detached: false,
        is_grein_managed: false,
        dirty_count: 0,
        added_lines: 0,
        deleted_lines: 0,
        attached_thread_ids: vec!["a1".to_string()],
    }];

    let alt_o = KeyEvent::new(KeyCode::Char('o'), KeyModifiers::ALT);

    // 1. Alt+O works in WRITE Composer, WRITE Terminal (without leaking to PTY), and MANAGE
    app.set_focus(FocusedPane::Composer);
    assert!(app.handle_key_event(alt_o));
    assert_eq!(app.top_modal(), Some(ActiveModal::QuickSwitcher));
    assert!(app.handle_key_event(key(KeyCode::Esc)));

    app.switch_thread("t1");
    app.set_focus(FocusedPane::Terminal);
    app.pending_actions.clear();
    assert!(app.handle_key_event(alt_o));
    assert_eq!(app.top_modal(), Some(ActiveModal::QuickSwitcher));
    assert!(!app
        .pending_actions
        .iter()
        .any(|a| matches!(a, AppAction::PtyWrite { .. })));
    assert!(app.handle_key_event(key(KeyCode::Esc)));

    app.set_focus(FocusedPane::Tree);
    assert!(app.handle_key_event(alt_o));
    assert_eq!(app.top_modal(), Some(ActiveModal::QuickSwitcher));
    assert!(app.handle_key_event(key(KeyCode::Esc)));

    // 2. Ctrl+G -> o opens QuickSwitcher in both Grein and Worktrees views
    app.switch_thread("a1");
    app.set_focus(FocusedPane::Composer);
    assert!(app.handle_key_event(ctrl('g')));
    assert_eq!(app.focused_pane(), FocusedPane::Tree);
    assert_eq!(app.worktree_panel.sidebar_view, SidebarView::Grein);
    assert!(app.handle_key_event(key(KeyCode::Char('o'))));
    assert_eq!(app.top_modal(), Some(ActiveModal::QuickSwitcher));
    assert!(app.handle_key_event(key(KeyCode::Esc)));

    app.set_focus(FocusedPane::Tree);
    assert!(app.handle_key_event(key(KeyCode::Tab)));
    assert_eq!(app.worktree_panel.sidebar_view, SidebarView::Worktrees);
    assert!(app.handle_key_event(key(KeyCode::Char('o'))));
    assert_eq!(app.top_modal(), Some(ActiveModal::QuickSwitcher));
    assert!(app.handle_key_event(key(KeyCode::Esc)));

    // 3. Inline rename, worktree filter, and transcript search still receive literal 'o'
    app.set_focus(FocusedPane::Tree);
    assert!(app.handle_key_event(key(KeyCode::Char('/'))));
    assert!(app.worktree_panel.worktree_filter_active);
    assert!(app.handle_key_event(key(KeyCode::Char('o'))));
    assert_eq!(app.top_modal(), None);
    assert_eq!(app.worktree_panel.worktree_filter_query, "o");
    assert!(app.handle_key_event(key(KeyCode::Esc)));

    assert!(app.handle_key_event(key(KeyCode::Tab)));
    assert_eq!(app.worktree_panel.sidebar_view, SidebarView::Grein);
    assert!(app.handle_key_event(key(KeyCode::Char('/'))));
    assert!(app.interaction.transcript_search.editing);
    assert!(app.handle_key_event(key(KeyCode::Char('o'))));
    assert_eq!(app.top_modal(), None);
    assert_eq!(app.interaction.transcript_search.query, "o");
    assert!(app.handle_key_event(key(KeyCode::Esc)));

    assert!(app.handle_key_event(key(KeyCode::Char('r'))));
    assert!(app.interaction.rename_prompt.is_some());
    assert!(app.handle_key_event(key(KeyCode::Char('o'))));
    assert_eq!(app.top_modal(), None);
    assert!(app
        .interaction
        .rename_prompt
        .as_ref()
        .unwrap()
        .buffer
        .ends_with('o'));
    assert!(app.handle_key_event(key(KeyCode::Esc)));
}

#[test]
fn tab_pins_unpins_and_ctrl_d_ctrl_u_page_without_breaking_ctrl_u_clear() {
    let mut app = build_switcher_test_app();
    for i in 0..10 {
        app.thread_store.threads.push(grein_tui::app::ThreadItem {
            id: format!("extra-{i}"),
            title: format!("Extra Thread {i:02}"),
            custom_name: None,
            anchors: Vec::new(),
        });
    }

    // Tab pins unpinned thread and unpins pinned thread
    app.open_quick_switcher_with_query("cache");
    assert!(app.handle_key_event(key(KeyCode::Tab)));
    assert_eq!(app.top_modal(), Some(ActiveModal::PinSlotPicker));
    assert_eq!(app.pin_slot_picker().unwrap().target_thread_id, "a2");
    assert!(app.handle_key_event(key(KeyCode::Enter)));
    assert!(app.split.is_pinned("a2"));

    app.open_quick_switcher_with_query("cache");
    assert!(app.handle_key_event(key(KeyCode::Tab)));
    assert_eq!(app.top_modal(), None);
    assert!(!app.split.is_pinned("a2"));

    // Ctrl+D pages down; Ctrl+U pages up when cursor is at 0, and clears query when pos > 0
    app.open_quick_switcher();
    assert!(app.handle_key_event(ctrl('d')));
    assert_eq!(app.quick_switcher().unwrap().selected_idx, 10);
    assert!(app.handle_key_event(ctrl('u')));
    assert_eq!(app.quick_switcher().unwrap().selected_idx, 0);

    type_str(&mut app, "ops");
    assert_eq!(app.quick_switcher().unwrap().query, "ops");
    assert!(app.handle_key_event(ctrl('u')));
    assert_eq!(app.quick_switcher().unwrap().query, "");
}
