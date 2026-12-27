use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use grein_core::ThreadKind;
use grein_tui::app::{App, AppAction, FocusedPane, SidebarView};
use grein_tui::engine_port::{HydratedSession, HydratedThread, ThreadMeta, TuiEngineEvent};
use grein_tui::keymap::{BindableAction, KeyChord, Keymap};
use grein_tui::runner::{apply_engine_event, apply_hydrated_session, rebuild_tree_nodes};
use grein_tui::split::{SlotAssignment, SlotId, SplitDirection, SplitLayout, SplitState};

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn ctrl(ch: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(ch), KeyModifiers::CONTROL)
}

fn ctrl_shift(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::CONTROL | KeyModifiers::SHIFT)
}

fn alt(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::ALT)
}

fn make_meta(id: &str, parent: Option<&str>, kind: ThreadKind) -> ThreadMeta {
    ThreadMeta {
        thread_id: id.to_string(),
        parent_thread_id: parent.map(str::to_string),
        kind,
        cwd: (kind == ThreadKind::Terminal).then(|| "/tmp".to_string()),
        ..ThreadMeta::default()
    }
}

fn build_nav_test_app() -> App {
    let mut app = App::new();
    apply_hydrated_session(
        &mut app,
        &HydratedSession {
            active_thread_id: "a1".to_string(),
            threads: vec![
                HydratedThread {
                    id: "a1".to_string(),
                    title: "Agent Alpha".to_string(),
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "a2".to_string(),
                    title: "Agent Beta".to_string(),
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "s1".to_string(),
                    title: "Shell One".to_string(),
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "a3".to_string(),
                    title: "Agent Gamma".to_string(),
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "a4".to_string(),
                    title: "Agent Delta".to_string(),
                    ..HydratedThread::default()
                },
            ],
        },
    );
    apply_engine_event(
        &mut app,
        TuiEngineEvent::ThreadMetadataUpdated {
            meta: vec![
                make_meta("a1", None, ThreadKind::Agent),
                make_meta("a2", None, ThreadKind::Agent),
                make_meta("s1", None, ThreadKind::Terminal),
                make_meta("a3", None, ThreadKind::Agent),
                make_meta("a4", None, ThreadKind::Agent),
            ],
        },
    );
    rebuild_tree_nodes(&mut app);
    app
}

#[test]
fn split_state_directional_nav_single_and_two_equal_and_outer_edges() {
    let mut single = SplitState::with_active_stage("a1");
    for dir in [
        SplitDirection::Left,
        SplitDirection::Right,
        SplitDirection::Up,
        SplitDirection::Down,
    ] {
        assert_eq!(single.neighbor_slot(dir), None);
        assert_eq!(single.focus_direction(dir), None);
    }
    assert_eq!(single.focused_pane, SlotId::Slot1);
    assert_eq!(single.last_focused_pane, None);

    let mut two = SplitState::with_active_stage("a1");
    two.pin_with_assignment(
        "p1",
        SlotAssignment {
            layout: SplitLayout::TwoEqual,
            pin_slot: 0,
            stage_slot: 1,
        },
    )
    .unwrap();
    assert_eq!(two.focused_pane, SlotId::Slot1);
    assert_eq!(two.last_focused_pane, None);

    // Outer-edge no-ops from Slot1
    for dir in [
        SplitDirection::Left,
        SplitDirection::Up,
        SplitDirection::Down,
    ] {
        assert_eq!(two.neighbor_slot(dir), None);
        assert_eq!(two.focus_direction(dir), None);
    }
    assert_eq!(two.focused_pane, SlotId::Slot1);
    assert_eq!(two.last_focused_pane, None);

    // Slot1 -> Right -> Slot2 -> Left -> Slot1
    assert_eq!(
        two.focus_direction(SplitDirection::Right),
        Some(SlotId::Slot2)
    );
    assert_eq!(two.focused_pane, SlotId::Slot2);
    assert_eq!(two.last_focused_pane, Some(SlotId::Slot1));

    for dir in [
        SplitDirection::Right,
        SplitDirection::Up,
        SplitDirection::Down,
    ] {
        assert_eq!(two.focus_direction(dir), None);
    }
    assert_eq!(two.focused_pane, SlotId::Slot2);
    assert_eq!(two.last_focused_pane, Some(SlotId::Slot1));

    assert_eq!(
        two.focus_direction(SplitDirection::Left),
        Some(SlotId::Slot1)
    );
    assert_eq!(two.focused_pane, SlotId::Slot1);
    assert_eq!(two.last_focused_pane, Some(SlotId::Slot2));
}

#[test]
fn split_state_directional_nav_1_plus_2_with_last_focused_memory() {
    let mut st = SplitState::with_active_stage("stage");
    st.pin_with_assignment(
        "p1",
        SlotAssignment {
            layout: SplitLayout::TwoEqual,
            pin_slot: 0,
            stage_slot: 1,
        },
    )
    .unwrap();
    st.pin_with_assignment(
        "p2",
        SlotAssignment {
            layout: SplitLayout::ThreeLeftOneRightTwo,
            pin_slot: 1,
            stage_slot: 2,
        },
    )
    .unwrap();
    assert_eq!(st.layout, SplitLayout::ThreeLeftOneRightTwo);
    // Slot1 = p1 (Full-L), Slot2 = p2 (TR), Slot3 = stage (BR)
    assert!(st.focus_slot(SlotId::Slot1));
    st.last_focused_pane = None;

    // Default Right from Full-L lands on TR (Slot2)
    assert_eq!(
        st.focus_direction(SplitDirection::Right),
        Some(SlotId::Slot2)
    );
    assert_eq!(st.focused_pane, SlotId::Slot2);

    // TR -> Down -> BR (Slot3)
    assert_eq!(
        st.focus_direction(SplitDirection::Down),
        Some(SlotId::Slot3)
    );
    assert_eq!(st.focused_pane, SlotId::Slot3);
    assert_eq!(st.last_focused_pane, Some(SlotId::Slot2));

    // BR -> Left -> Full-L -> Right -> BR (restores via last_focused_pane)
    assert_eq!(
        st.focus_direction(SplitDirection::Left),
        Some(SlotId::Slot1)
    );
    assert_eq!(st.focused_pane, SlotId::Slot1);
    assert_eq!(st.last_focused_pane, Some(SlotId::Slot3));

    assert_eq!(
        st.focus_direction(SplitDirection::Right),
        Some(SlotId::Slot3)
    );
    assert_eq!(st.focused_pane, SlotId::Slot3);
    assert_eq!(st.last_focused_pane, Some(SlotId::Slot1));

    // BR -> Up -> TR -> Left -> Full-L -> Right -> TR
    assert_eq!(st.focus_direction(SplitDirection::Up), Some(SlotId::Slot2));
    assert_eq!(
        st.focus_direction(SplitDirection::Left),
        Some(SlotId::Slot1)
    );
    assert_eq!(st.last_focused_pane, Some(SlotId::Slot2));
    assert_eq!(
        st.focus_direction(SplitDirection::Right),
        Some(SlotId::Slot2)
    );

    // Outer-edge no-ops across all 3 panes
    assert_eq!(st.focus_direction(SplitDirection::Up), None);
    assert_eq!(st.focus_direction(SplitDirection::Right), None);
    assert!(st.focus_slot(SlotId::Slot3));
    assert_eq!(st.focus_direction(SplitDirection::Down), None);
    assert_eq!(st.focus_direction(SplitDirection::Right), None);
    assert!(st.focus_slot(SlotId::Slot1));
    assert_eq!(st.focus_direction(SplitDirection::Left), None);
    assert_eq!(st.focus_direction(SplitDirection::Up), None);
    assert_eq!(st.focus_direction(SplitDirection::Down), None);
}

#[test]
fn split_state_directional_nav_2_plus_1_with_last_focused_memory() {
    let mut st = SplitState::with_active_stage("stage");
    st.pin_with_assignment(
        "p1",
        SlotAssignment {
            layout: SplitLayout::TwoEqual,
            pin_slot: 0,
            stage_slot: 1,
        },
    )
    .unwrap();
    st.pin_with_assignment(
        "p2",
        SlotAssignment {
            layout: SplitLayout::ThreeLeftTwoRightOne,
            pin_slot: 1,
            stage_slot: 2,
        },
    )
    .unwrap();
    assert_eq!(st.layout, SplitLayout::ThreeLeftTwoRightOne);
    // Slot1 = p1 (TL), Slot2 = p2 (BL), Slot3 = stage (Full-R)
    assert!(st.focus_slot(SlotId::Slot3));
    st.last_focused_pane = None;

    // Default Left from Full-R lands on TL (Slot1)
    assert_eq!(
        st.focus_direction(SplitDirection::Left),
        Some(SlotId::Slot1)
    );
    // TL -> Down -> BL (Slot2)
    assert_eq!(
        st.focus_direction(SplitDirection::Down),
        Some(SlotId::Slot2)
    );
    // BL -> Right -> Full-R -> Left -> BL (via last_focused_pane)
    assert_eq!(
        st.focus_direction(SplitDirection::Right),
        Some(SlotId::Slot3)
    );
    assert_eq!(st.last_focused_pane, Some(SlotId::Slot2));
    assert_eq!(
        st.focus_direction(SplitDirection::Left),
        Some(SlotId::Slot2)
    );

    // BL -> Up -> TL -> Right -> Full-R -> Left -> TL
    assert_eq!(st.focus_direction(SplitDirection::Up), Some(SlotId::Slot1));
    assert_eq!(
        st.focus_direction(SplitDirection::Right),
        Some(SlotId::Slot3)
    );
    assert_eq!(st.last_focused_pane, Some(SlotId::Slot1));
    assert_eq!(
        st.focus_direction(SplitDirection::Left),
        Some(SlotId::Slot1)
    );

    // Outer edges
    assert_eq!(st.focus_direction(SplitDirection::Up), None);
    assert_eq!(st.focus_direction(SplitDirection::Left), None);
    assert!(st.focus_slot(SlotId::Slot2));
    assert_eq!(st.focus_direction(SplitDirection::Down), None);
    assert_eq!(st.focus_direction(SplitDirection::Left), None);
    assert!(st.focus_slot(SlotId::Slot3));
    assert_eq!(st.focus_direction(SplitDirection::Right), None);
    assert_eq!(st.focus_direction(SplitDirection::Up), None);
    assert_eq!(st.focus_direction(SplitDirection::Down), None);
}

#[test]
fn split_state_directional_nav_2_by_2_four_grid_and_cleanup_on_unpin() {
    let mut st = SplitState::with_active_stage("stage");
    st.pin_with_assignment(
        "p1",
        SlotAssignment {
            layout: SplitLayout::TwoEqual,
            pin_slot: 0,
            stage_slot: 1,
        },
    )
    .unwrap();
    st.pin_with_assignment(
        "p2",
        SlotAssignment {
            layout: SplitLayout::ThreeLeftOneRightTwo,
            pin_slot: 1,
            stage_slot: 2,
        },
    )
    .unwrap();
    st.pin_with_assignment(
        "p3",
        SlotAssignment {
            layout: SplitLayout::FourGrid,
            pin_slot: 2,
            stage_slot: 3,
        },
    )
    .unwrap();
    assert_eq!(st.layout, SplitLayout::FourGrid);
    assert!(st.focus_slot(SlotId::Slot1));
    st.last_focused_pane = None;

    // Pinned focus in 3-pin layout demounts Stage (Slot4): Slot1=TL, Slot3=BL, Slot2=Full-R
    assert_eq!(
        st.focus_direction(SplitDirection::Right),
        Some(SlotId::Slot2)
    );
    assert_eq!(st.focus_direction(SplitDirection::Down), None);
    assert_eq!(st.focus_direction(SplitDirection::Right), None);
    assert_eq!(
        st.focus_direction(SplitDirection::Left),
        Some(SlotId::Slot1)
    );
    assert_eq!(
        st.focus_direction(SplitDirection::Down),
        Some(SlotId::Slot3)
    );
    assert_eq!(
        st.focus_direction(SplitDirection::Right),
        Some(SlotId::Slot2)
    );
    assert_eq!(
        st.focus_direction(SplitDirection::Left),
        Some(SlotId::Slot3)
    );
    assert_eq!(st.focus_direction(SplitDirection::Up), Some(SlotId::Slot1));

    // Focusing Stage (Slot4) mounts 2x2: Stage exits cleanly to Slot2 (Up) or Slot3 (Left)
    assert!(st.focus_slot(SlotId::Slot4));
    assert_eq!(st.focus_direction(SplitDirection::Right), None);
    assert_eq!(st.focus_direction(SplitDirection::Down), None);
    assert_eq!(st.focus_direction(SplitDirection::Up), Some(SlotId::Slot2));
    assert!(st.focus_slot(SlotId::Slot4));
    assert_eq!(
        st.focus_direction(SplitDirection::Left),
        Some(SlotId::Slot3)
    );

    // Outer edges on pinned slots when Stage is demounted
    for (slot, bad_dirs) in [
        (SlotId::Slot1, [SplitDirection::Left, SplitDirection::Up]),
        (SlotId::Slot2, [SplitDirection::Right, SplitDirection::Down]),
        (SlotId::Slot3, [SplitDirection::Left, SplitDirection::Down]),
    ] {
        assert!(st.focus_slot(slot));
        for dir in bad_dirs {
            assert_eq!(st.focus_direction(dir), None);
            assert_eq!(st.focused_pane, slot);
        }
    }

    // unpin, remove_thread, and unpin_all reset/clamp last_focused_pane cleanly
    assert!(st.focus_slot(SlotId::Slot4));
    let _ = st.focus_direction(SplitDirection::Left);
    assert_eq!(st.last_focused_pane, Some(SlotId::Slot4));
    assert!(st.unpin("p3"));
    assert_eq!(st.last_focused_pane, None);

    assert!(st.focus_slot(SlotId::Slot3));
    let _ = st.focus_direction(SplitDirection::Left);
    assert_eq!(st.last_focused_pane, Some(SlotId::Slot3));
    st.remove_thread("stage");
    assert!(st
        .last_focused_pane
        .is_none_or(|s| s.index() < st.pane_count() && s != st.focused_pane));

    assert_eq!(st.unpin_all(Some("p1")), 2);
    assert_eq!(st.last_focused_pane, None);
    assert_eq!(st.focused_pane, SlotId::Slot1);
}

#[test]
fn keymap_focus_pane_actions_defaults_aliases_and_rebind() {
    for (action, name, alias, key_code) in [
        (
            BindableAction::FocusPaneLeft,
            "focus_pane_left",
            "split_left",
            KeyCode::Left,
        ),
        (
            BindableAction::FocusPaneRight,
            "focus_pane_right",
            "split_right",
            KeyCode::Right,
        ),
        (
            BindableAction::FocusPaneUp,
            "focus_pane_up",
            "split_up",
            KeyCode::Up,
        ),
        (
            BindableAction::FocusPaneDown,
            "focus_pane_down",
            "split_down",
            KeyCode::Down,
        ),
    ] {
        assert!(BindableAction::all().contains(&action));
        assert_eq!(action.as_str(), name);
        assert_eq!(BindableAction::from_str(name), Some(action));
        assert_eq!(BindableAction::from_str(alias), Some(action));
        assert!(!action.description().is_empty());
        assert_eq!(
            action.default_chords(),
            vec![KeyChord::new(
                key_code,
                KeyModifiers::CONTROL | KeyModifiers::SHIFT
            )]
        );
    }

    let km = Keymap::default();
    assert_eq!(
        km.match_write_key(ctrl_shift(KeyCode::Left)),
        Some(BindableAction::FocusPaneLeft)
    );
    assert_eq!(
        km.match_write_key(ctrl_shift(KeyCode::Right)),
        Some(BindableAction::FocusPaneRight)
    );
    assert_eq!(
        km.match_write_key(ctrl_shift(KeyCode::Up)),
        Some(BindableAction::FocusPaneUp)
    );
    assert_eq!(
        km.match_write_key(ctrl_shift(KeyCode::Down)),
        Some(BindableAction::FocusPaneDown)
    );
    // Alt+Left / Alt+Right remain unbound so Composer word-jumping & Terminal escape seqs stay intact
    assert_eq!(km.match_write_key(alt(KeyCode::Left)), None);
    assert_eq!(km.match_write_key(alt(KeyCode::Right)), None);

    // :bind focus_pane_left alt+h overrides default binding
    let mut app = build_nav_test_app();
    app.execute_sidebar_command(":pin s1 2");
    assert_eq!(app.split.focused_pane, SlotId::Slot2);
    app.execute_sidebar_command(":bind focus_pane_left alt+h");
    assert_eq!(
        app.ui_prefs
            .keymap
            .canonical_for(BindableAction::FocusPaneLeft),
        "alt+h"
    );
    assert_eq!(
        app.ui_prefs
            .keymap
            .match_write_key(ctrl_shift(KeyCode::Left)),
        None
    );
    assert!(app.handle_key_event(KeyEvent::new(KeyCode::Char('h'), KeyModifiers::ALT)));
    assert_eq!(app.split.focused_pane, SlotId::Slot1);
    assert_eq!(app.active_thread_id(), "a1");
}

#[test]
fn app_directional_nav_cross_mode_empty_stage_word_jump_and_non_split_pty() {
    let mut app = build_nav_test_app();

    // 1. Non-split WRITE Terminal forwards Ctrl+Shift+Arrow to PTY cleanly
    app.request_activate_thread("s1", true);
    assert_eq!(app.focused_pane(), FocusedPane::Terminal);
    assert!(!app.split.is_split());
    app.pending_actions.clear();
    assert!(app.handle_key_event(ctrl_shift(KeyCode::Left)));
    assert!(matches!(
        app.pending_actions.pop_front(),
        Some(AppAction::PtyWrite { ref thread_id, ref bytes })
            if thread_id == "s1" && bytes == b"\x1b[1;6D"
    ));

    // Non-split WRITE Terminal forwards Alt+Left as well
    assert!(app.handle_key_event(alt(KeyCode::Left)));
    assert!(matches!(
        app.pending_actions.pop_front(),
        Some(AppAction::PtyWrite { ref thread_id, ref bytes })
            if thread_id == "s1" && bytes == b"\x1b[1;3D"
    ));

    // 2. Pin s1 (Shell) to Slot1 (Left), a1 (Agent) stays on Stage Slot2 (Right) in 1+1
    app.request_activate_thread("a1", true);
    app.execute_sidebar_command(":pin s1 1");
    assert_eq!(app.split.layout, SplitLayout::TwoEqual);
    assert_eq!(app.split.focused_pane, SlotId::Slot1);

    // Pin a2 (Agent) to TR (Slot2) in 1+2: Slot1=s1(Shell), Slot2=a2(Agent), Slot3=a1(Agent Stage)
    app.execute_sidebar_command(":pin a2 1");
    assert_eq!(app.split.layout, SplitLayout::ThreeLeftOneRightTwo);
    assert!(app.focus_split_slot(SlotId::Slot2));
    assert_eq!(app.split.focused_pane, SlotId::Slot2);
    assert_eq!(app.active_thread_id(), "a2");
    assert_eq!(app.focused_pane(), FocusedPane::Composer);

    // WRITE · AGENT (Slot2) -> Down -> WRITE · AGENT (Slot3, a1)
    assert!(app.handle_key_event(ctrl_shift(KeyCode::Down)));
    assert_eq!(app.split.focused_pane, SlotId::Slot3);
    assert_eq!(app.active_thread_id(), "a1");
    assert_eq!(app.focused_pane(), FocusedPane::Composer);

    // Alt+Left / Alt+Right word-jump preserved in Composer during split mode
    app.composer.input_buffer = "hello world".to_string();
    app.composer.cursor_position = app.composer.input_buffer.len();
    assert!(app.handle_key_event(alt(KeyCode::Left)));
    assert_eq!(app.composer.cursor_position, 6);
    assert!(app.handle_key_event(alt(KeyCode::Right)));
    assert_eq!(app.composer.cursor_position, 11);

    // WRITE · AGENT (Slot3, BR) -> Left -> WRITE · SHELL (Slot1, Full-L)
    assert!(app.handle_key_event(ctrl_shift(KeyCode::Left)));
    assert_eq!(app.split.focused_pane, SlotId::Slot1);
    assert_eq!(app.active_thread_id(), "s1");
    assert_eq!(app.focused_pane(), FocusedPane::Terminal);
    assert_eq!(app.split.last_focused_pane, Some(SlotId::Slot3));

    // Outer-edge clamp in WRITE · SHELL is a no-op and does NOT emit PtyWrite
    app.pending_actions.clear();
    assert!(app.handle_key_event(ctrl_shift(KeyCode::Left)));
    assert_eq!(app.split.focused_pane, SlotId::Slot1);
    assert_eq!(app.focused_pane(), FocusedPane::Terminal);
    assert!(app.pending_actions.is_empty());

    // Enter MANAGE via Ctrl+G, then Ctrl+Shift+Right jumps back to BR (Slot3) in WRITE · AGENT!
    assert!(app.handle_key_event(ctrl('g')));
    assert_eq!(app.focused_pane(), FocusedPane::Tree);
    // Outer-edge clamp in MANAGE stays in Tree
    assert!(app.handle_key_event(ctrl_shift(KeyCode::Left)));
    assert_eq!(app.focused_pane(), FocusedPane::Tree);
    assert_eq!(app.split.focused_pane, SlotId::Slot1);

    assert!(app.handle_key_event(ctrl_shift(KeyCode::Right)));
    assert_eq!(app.split.focused_pane, SlotId::Slot3);
    assert_eq!(app.active_thread_id(), "a1");
    assert_eq!(app.focused_pane(), FocusedPane::Composer);
    assert_eq!(app.worktree_panel.sidebar_view, SidebarView::Grein);

    // 3. Empty Stage transition: clear active_stage, focus Shell (Slot1), navigate Right -> BR (empty Stage)
    app.split.remove_thread("a1");
    assert_eq!(app.split.active_stage, None);
    assert!(app.focus_split_slot(SlotId::Slot1));
    assert_eq!(app.focused_pane(), FocusedPane::Terminal);
    assert!(app.handle_key_event(ctrl_shift(KeyCode::Right)));
    assert_eq!(app.split.focused_pane, SlotId::Slot3);
    assert_eq!(app.focused_pane(), FocusedPane::Tree);
    assert!(app
        .interaction
        .status_notice
        .as_deref()
        .is_some_and(|n| n.contains("Active Stage is empty")));

    // From empty Stage (MANAGE / Tree), Ctrl+Shift+Left returns to Shell (Slot1) in WRITE · SHELL
    assert!(app.handle_key_event(ctrl_shift(KeyCode::Left)));
    assert_eq!(app.split.focused_pane, SlotId::Slot1);
    assert_eq!(app.active_thread_id(), "s1");
    assert_eq!(app.focused_pane(), FocusedPane::Terminal);

    // Unused helper sanity check
    let _ = key(KeyCode::Null);
}
