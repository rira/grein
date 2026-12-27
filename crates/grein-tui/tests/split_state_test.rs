use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use grein_core::ThreadKind;
use grein_tui::app::{palette_command_specs, ActiveModal, App, FocusedPane, SidebarView};
use grein_tui::engine_port::{HydratedSession, HydratedThread, ThreadMeta, TuiEngineEvent};
use grein_tui::keymap::{BindableAction, Keymap};
use grein_tui::render::render_app_mut;
use grein_tui::runner::{apply_engine_event, apply_hydrated_session, rebuild_tree_nodes};
use grein_tui::split::{
    PinSlotPickerModal, SlotAssignment, SlotId, SplitLayout, SplitState, MAX_PINNED_PANES,
};
use ratatui::backend::TestBackend;
use ratatui::layout::Rect;
use ratatui::Terminal;

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn ctrl(ch: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(ch), KeyModifiers::CONTROL)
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

fn build_split_test_app() -> App {
    let mut app = App::new();
    apply_hydrated_session(
        &mut app,
        &HydratedSession {
            active_thread_id: "a1".to_string(),
            threads: vec![
                HydratedThread {
                    id: "g1".to_string(),
                    title: "Backend Group".to_string(),
                    ..HydratedThread::default()
                },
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
                make_meta("g1", None, ThreadKind::Group),
                make_meta("a1", Some("g1"), ThreadKind::Agent),
                make_meta("a2", Some("g1"), ThreadKind::Agent),
                make_meta("s1", Some("g1"), ThreadKind::Terminal),
                make_meta("a3", None, ThreadKind::Agent),
                make_meta("a4", None, ThreadKind::Agent),
            ],
        },
    );
    rebuild_tree_nodes(&mut app);
    app
}

fn select_thread_in_tree(app: &mut App, thread_id: &str) {
    let idx = app
        .thread_store
        .tree
        .nodes
        .iter()
        .position(|n| matches!(n, grein_tui::ui::tree::TreeNode::Thread(t) if t.id == thread_id))
        .expect("thread present in tree");
    app.thread_store.tree.select_index(idx);
}

#[test]
fn split_geometry_supports_all_five_layouts_including_1_plus_2_and_2_plus_1() {
    let area = Rect::new(0, 0, 120, 40);

    let mut st = SplitState::with_active_stage("a1");
    let slots = st.compute_split_rects(area);
    assert_eq!(slots.len(), 1);
    assert_eq!(slots[0].rect, area);

    let m0 = PinSlotPickerModal::for_split(&st, "a2", "Agent Beta");
    assert_eq!(m0.options.len(), 2);
    st.pin_with_assignment("a2", m0.options[1].assignment)
        .unwrap();
    assert_eq!(st.layout, SplitLayout::TwoEqual);
    let slots = st.compute_split_rects(area);
    assert_eq!(slots.len(), 2);
    assert!(!slots[0].is_pinned);
    assert_eq!(slots[0].thread_id.as_deref(), Some("a1"));
    assert!(slots[1].is_pinned);
    assert_eq!(slots[1].thread_id.as_deref(), Some("a2"));

    let m1 = PinSlotPickerModal::for_split(&st, "s1", "Shell One");
    assert_eq!(m1.options.len(), 4);
    st.pin_with_assignment("s1", m1.options[2].assignment)
        .unwrap();
    assert_eq!(st.layout, SplitLayout::ThreeLeftTwoRightOne);
    let slots = st.compute_split_rects(area);
    assert_eq!(slots.len(), 3);
    assert_eq!(slots[0].rect.width, 60);
    assert_eq!(slots[0].rect.height, 20);
    assert_eq!(slots[1].rect.width, 60);
    assert_eq!(slots[1].rect.height, 20);
    assert_eq!(slots[2].rect.width, 60);
    assert_eq!(slots[2].rect.height, 40);
    assert_eq!(slots[0].thread_id.as_deref(), Some("s1"));
    assert_eq!(slots[1].thread_id.as_deref(), Some("a1"));
    assert!(!slots[1].is_pinned);
    assert_eq!(slots[2].thread_id.as_deref(), Some("a2"));
    assert!(slots[2].is_pinned);

    let m2 = PinSlotPickerModal::for_split(&st, "a3", "Agent Gamma");
    assert_eq!(m2.options.len(), 4);
    assert_eq!(m2.selected_index, 1);
    st.pin_with_assignment("a3", m2.selected_option().unwrap().assignment)
        .unwrap();
    assert_eq!(st.layout, SplitLayout::FourGrid);
    let demounted = st.compute_split_rects(area);
    assert_eq!(demounted.len(), 3);
    assert_eq!(demounted[0].rect.width, 60);
    assert_eq!(demounted[0].rect.height, 40);
    assert_eq!(demounted[0].thread_id.as_deref(), Some("s1"));

    assert!(st.focus_slot(st.stage_slot_id()));
    let slots = st.compute_split_rects(area);
    assert_eq!(slots.len(), 4);
    for slot in &slots {
        assert_eq!(slot.rect.width, 60);
        assert_eq!(slot.rect.height, 20);
    }
    assert_eq!(slots[0].thread_id.as_deref(), Some("s1"));
    assert_eq!(slots[1].thread_id.as_deref(), Some("a3"));
    assert_eq!(slots[2].thread_id.as_deref(), Some("a1"));
    assert!(!slots[2].is_pinned);
    assert_eq!(slots[3].thread_id.as_deref(), Some("a2"));
}

#[test]
fn manage_p_opens_modal_navigates_with_arrows_digits_enter_esc_and_enforces_guards() {
    let mut app = build_split_test_app();
    app.set_focus(FocusedPane::Tree);
    assert_eq!(app.worktree_panel.sidebar_view, SidebarView::Grein);

    // Group folder cannot be pinned -> clear notice, no modal
    select_thread_in_tree(&mut app, "g1");
    assert!(app.handle_key_event(key(KeyCode::Char('p'))));
    assert!(app.pin_slot_picker().is_none());
    assert!(app
        .interaction
        .status_notice
        .as_deref()
        .is_some_and(|n| n.contains("Cannot pin group folders")));

    // Pin a2 via p -> Esc cancels cleanly
    select_thread_in_tree(&mut app, "a2");
    assert!(app.handle_key_event(key(KeyCode::Char('p'))));
    assert_eq!(app.top_modal(), Some(ActiveModal::PinSlotPicker));
    assert_eq!(app.pin_slot_picker().unwrap().options.len(), 2);
    assert!(app.handle_key_event(key(KeyCode::Esc)));
    assert!(app.pin_slot_picker().is_none());
    assert!(!app.split.is_split());

    // Pin a2 via p -> Right arrow -> Left arrow -> Enter
    assert!(app.handle_key_event(key(KeyCode::Char('p'))));
    assert!(app.handle_key_event(key(KeyCode::Right)));
    assert_eq!(app.pin_slot_picker().unwrap().selected_index, 1);
    assert!(app.handle_key_event(key(KeyCode::Left)));
    assert_eq!(app.pin_slot_picker().unwrap().selected_index, 0);
    assert!(app.handle_key_event(key(KeyCode::Enter)));
    assert!(app.pin_slot_picker().is_none());
    assert_eq!(app.split.pinned, vec!["a2".to_string()]);
    assert_eq!(app.split.active_stage.as_deref(), Some("a1"));

    // Pin s1 (2nd pin) via 1+2 / 2+1 modal navigation + digit shortcut '3'
    select_thread_in_tree(&mut app, "s1");
    assert!(app.handle_key_event(key(KeyCode::Char('p'))));
    {
        let modal = app.pin_slot_picker().unwrap();
        assert_eq!(modal.options.len(), 4);
        assert!(modal.options[0]
            .ascii_preview
            .iter()
            .any(|l| l.contains("NEW")));
    }
    assert!(app.handle_key_event(key(KeyCode::Down)));
    assert_eq!(app.pin_slot_picker().unwrap().selected_index, 2);
    assert!(app.handle_key_event(key(KeyCode::Up)));
    assert_eq!(app.pin_slot_picker().unwrap().selected_index, 0);
    assert!(app.handle_key_event(key(KeyCode::Char('3'))));
    assert_eq!(app.split.layout, SplitLayout::ThreeLeftTwoRightOne);
    assert_eq!(app.split.pinned.len(), 2);

    // Pin a3 (3rd pin) via Enter (default next slot)
    select_thread_in_tree(&mut app, "a3");
    assert!(app.handle_key_event(key(KeyCode::Char('p'))));
    assert_eq!(app.pin_slot_picker().unwrap().options.len(), 4);
    assert!(app.handle_key_event(key(KeyCode::Enter)));
    assert_eq!(app.split.layout, SplitLayout::FourGrid);
    assert_eq!(app.split.pinned.len(), MAX_PINNED_PANES);

    // 4th pin is blocked with warning notice
    select_thread_in_tree(&mut app, "a4");
    assert!(app.handle_key_event(key(KeyCode::Char('p'))));
    assert!(app.pin_slot_picker().is_none());
    assert!(app
        .interaction
        .status_notice
        .as_deref()
        .is_some_and(|n| n.contains("Maximum 3") || n.contains("more than 3")));

    // Pressing p on already-pinned a2 unpins immediately & collapses 4 -> 3 -> 2 -> 1
    select_thread_in_tree(&mut app, "a2");
    assert!(app.handle_key_event(key(KeyCode::Char('p'))));
    assert_eq!(app.split.pane_count(), 3);
    assert_eq!(app.split.active_stage.as_deref(), Some("a1"));

    select_thread_in_tree(&mut app, "s1");
    assert!(app.handle_key_event(key(KeyCode::Char('p'))));
    assert_eq!(app.split.pane_count(), 2);
    assert_eq!(app.split.layout, SplitLayout::TwoEqual);

    select_thread_in_tree(&mut app, "a3");
    assert!(app.handle_key_event(key(KeyCode::Char('p'))));
    assert_eq!(app.split.pane_count(), 1);
    assert_eq!(app.split.layout, SplitLayout::Single);
    assert!(!app.split.is_split());
    assert_eq!(app.split.active_stage.as_deref(), Some("a1"));
}

#[test]
fn anti_duplication_and_focus_cycling_with_w_ctrl_g_w_and_bindable_actions() {
    let mut app = build_split_test_app();

    // Keymap exposes focus_next_pane and focus_prev_pane
    assert!(BindableAction::all().contains(&BindableAction::FocusNextPane));
    assert!(BindableAction::all().contains(&BindableAction::FocusPrevPane));
    assert_eq!(
        BindableAction::from_str("focus_next_pane"),
        Some(BindableAction::FocusNextPane)
    );
    assert_eq!(
        BindableAction::from_str("focus_prev_pane"),
        Some(BindableAction::FocusPrevPane)
    );
    let mut km = Keymap::default();
    km.bind(BindableAction::FocusNextPane, "alt+w").unwrap();
    km.bind(BindableAction::FocusPrevPane, "alt+q").unwrap();
    assert_eq!(km.canonical_for(BindableAction::FocusNextPane), "alt+w");
    assert_eq!(km.canonical_for(BindableAction::FocusPrevPane), "alt+q");

    // Pin s1 (shell) to Left (slot 0), a1 stays on Stage (slot 1)
    app.set_focus(FocusedPane::Tree);
    select_thread_in_tree(&mut app, "s1");
    assert!(app.handle_key_event(key(KeyCode::Char('p'))));
    assert!(app.handle_key_event(key(KeyCode::Char('1'))));
    assert_eq!(app.split.pinned, vec!["s1".to_string()]);
    assert_eq!(app.split.active_stage.as_deref(), Some("a1"));

    // Switching to pinned thread s1 focuses slot 0 without duplicating s1 into active_stage
    app.switch_thread("s1");
    assert_eq!(app.split.focused_pane, SlotId::Slot1);
    assert_eq!(app.split.active_stage.as_deref(), Some("a1"));

    // Switching to unpinned thread a2 updates active_stage to a2 and focuses Stage (slot 1)
    app.request_activate_thread("a2", true);
    assert_eq!(app.split.active_stage.as_deref(), Some("a2"));
    assert_eq!(app.split.focused_pane, SlotId::Slot2);
    assert_eq!(app.focused_pane(), FocusedPane::Composer);

    // Ctrl+G w cycles from Stage (a2, slot 1) to Pinned Shell (s1, slot 0) and enters WRITE Terminal
    assert!(app.handle_key_event(ctrl('g')));
    assert_eq!(app.focused_pane(), FocusedPane::Tree);
    assert!(app.handle_key_event(key(KeyCode::Char('w'))));
    assert_eq!(app.split.focused_pane, SlotId::Slot1);
    assert_eq!(app.active_thread_id(), "s1");
    assert_eq!(app.focused_pane(), FocusedPane::Terminal);
    assert_eq!(app.split.active_stage.as_deref(), Some("a2"));

    // Ctrl+G w cycles back to Stage (a2, slot 1) and enters WRITE Composer
    assert!(app.handle_key_event(ctrl('g')));
    assert!(app.handle_key_event(key(KeyCode::Char('w'))));
    assert_eq!(app.split.focused_pane, SlotId::Slot2);
    assert_eq!(app.active_thread_id(), "a2");
    assert_eq!(app.focused_pane(), FocusedPane::Composer);

    // Bound FocusNextPane / FocusPrevPane work directly in WRITE mode
    app.ui_prefs
        .keymap
        .bind(BindableAction::FocusNextPane, "alt+w")
        .unwrap();
    app.ui_prefs
        .keymap
        .bind(BindableAction::FocusPrevPane, "alt+q")
        .unwrap();
    assert!(app.handle_key_event(KeyEvent::new(KeyCode::Char('w'), KeyModifiers::ALT)));
    assert_eq!(app.split.focused_pane, SlotId::Slot1);
    assert_eq!(app.active_thread_id(), "s1");
    assert_eq!(app.focused_pane(), FocusedPane::Terminal);
    assert!(app.handle_key_event(KeyEvent::new(KeyCode::Char('q'), KeyModifiers::ALT)));
    assert_eq!(app.split.focused_pane, SlotId::Slot2);
    assert_eq!(app.active_thread_id(), "a2");
    assert_eq!(app.focused_pane(), FocusedPane::Composer);

    // Single-pane w in MANAGE enters WRITE cleanly
    app.execute_sidebar_command(":unpin-all");
    assert!(!app.split.is_split());
    app.set_focus(FocusedPane::Tree);
    select_thread_in_tree(&mut app, "a2");
    assert!(app.handle_key_event(key(KeyCode::Char('w'))));
    assert_eq!(app.focused_pane(), FocusedPane::Composer);
    assert_eq!(app.active_thread_id(), "a2");
}

#[test]
fn palette_commands_pin_unpin_unpin_all_worktrees_p_and_sidebar_badge_rendering() {
    assert!(palette_command_specs().iter().any(|(c, _)| *c == "pin"));
    assert!(palette_command_specs().iter().any(|(c, _)| *c == "unpin"));
    assert!(palette_command_specs()
        .iter()
        .any(|(c, _)| *c == "unpin-all"));

    let mut app = build_split_test_app();
    app.set_focus(FocusedPane::Tree);

    // Worktrees view preserves plain 'p' for Command Palette
    assert!(app.handle_key_event(key(KeyCode::Tab)));
    assert_eq!(app.worktree_panel.sidebar_view, SidebarView::Worktrees);
    assert!(app.handle_key_event(key(KeyCode::Char('p'))));
    assert!(app.is_palette_active());
    assert!(app.handle_key_event(key(KeyCode::Esc)));
    assert!(app.handle_key_event(key(KeyCode::Tab)));
    assert_eq!(app.worktree_panel.sidebar_view, SidebarView::Grein);

    // :pin a2 1 pins a2 directly; :pin a3 opens modal -> Enter pins a3
    app.execute_sidebar_command(":pin a2 1");
    assert_eq!(app.split.pinned, vec!["a2".to_string()]);
    app.execute_sidebar_command(":pin a3");
    assert_eq!(app.top_modal(), Some(ActiveModal::PinSlotPicker));
    assert!(app.handle_key_event(key(KeyCode::Enter)));
    assert_eq!(app.split.pinned.len(), 2);

    // Sidebar renders 📌 badge on pinned threads
    let screen_with_pins = render_screen(&mut app, 110, 26);
    assert!(
        screen_with_pins.contains("📌"),
        "expected 📌 badge in sidebar:\n{screen_with_pins}"
    );

    // :unpin a2 removes a2; :unpin-all returns to Single and clears 📌 badges
    app.execute_sidebar_command(":unpin a2");
    assert_eq!(app.split.pinned, vec!["a3".to_string()]);
    app.execute_sidebar_command(":unpin-all");
    assert!(!app.split.is_split());
    assert_eq!(app.split.layout, SplitLayout::Single);

    let screen_without_pins = render_screen(&mut app, 110, 26);
    assert!(
        !screen_without_pins.contains("📌"),
        "expected 📌 badge removed after :unpin-all:\n{screen_without_pins}"
    );
}

#[test]
fn thread_deleted_event_cleans_up_pinned_stage_and_open_pin_modal() {
    let mut app = build_split_test_app();
    app.execute_sidebar_command(":pin a2 1");
    app.execute_sidebar_command(":pin s1 1");
    assert_eq!(app.split.pane_count(), 3);

    // Open pin modal for a3, then delete a3 -> modal closes cleanly
    app.set_focus(FocusedPane::Tree);
    select_thread_in_tree(&mut app, "a3");
    assert!(app.handle_key_event(key(KeyCode::Char('p'))));
    assert_eq!(app.top_modal(), Some(ActiveModal::PinSlotPicker));

    apply_engine_event(
        &mut app,
        TuiEngineEvent::ThreadDeleted {
            thread_id: "a3".to_string(),
            next_active_thread_id: "a1".to_string(),
        },
    );
    assert!(app.pin_slot_picker().is_none());

    // Delete pinned thread a2 -> collapses 3 -> 2
    apply_engine_event(
        &mut app,
        TuiEngineEvent::ThreadDeleted {
            thread_id: "a2".to_string(),
            next_active_thread_id: "a1".to_string(),
        },
    );
    assert_eq!(app.split.pinned, vec!["s1".to_string()]);
    assert_eq!(app.split.layout, SplitLayout::TwoEqual);

    // Focus active stage thread a1, then delete a1 -> transitions cleanly to a4 on stage
    app.request_activate_thread("a1", false);
    assert_eq!(app.active_thread_id(), "a1");
    apply_engine_event(
        &mut app,
        TuiEngineEvent::ThreadDeleted {
            thread_id: "a1".to_string(),
            next_active_thread_id: "a4".to_string(),
        },
    );
    assert_eq!(app.active_thread_id(), "a4");
    assert_eq!(app.split.active_stage.as_deref(), Some("a4"));
    assert_eq!(app.split.pinned, vec!["s1".to_string()]);
}

fn slot_threads(st: &SplitState) -> Vec<Option<&str>> {
    (0..st.pane_count())
        .map(|idx| st.thread_at_slot(idx))
        .collect()
}

#[test]
fn two_to_three_options_preserve_existing_stage_and_pin_halves() {
    let mut base_right_pin = SplitState::with_active_stage("s0");
    base_right_pin
        .pin_with_assignment(
            "p1",
            SlotAssignment {
                layout: SplitLayout::TwoEqual,
                pin_slot: 1,
                stage_slot: 0,
            },
        )
        .unwrap();
    let modal = PinSlotPickerModal::for_split(&base_right_pin, "p2", "Pin 2");
    assert_eq!(modal.options.len(), 4);
    assert_eq!(modal.options[0].title, "1+2 · Top-Right");
    assert!(modal.options[0].ascii_preview[1].contains("STG"));
    assert!(modal.options[0].ascii_preview[1].contains("NEW"));
    assert!(modal.options[0].ascii_preview[3].contains("#1"));

    let expected = [
        (
            0,
            SplitLayout::ThreeLeftOneRightTwo,
            vec![Some("s0"), Some("p2"), Some("p1")],
        ),
        (
            1,
            SplitLayout::ThreeLeftOneRightTwo,
            vec![Some("s0"), Some("p1"), Some("p2")],
        ),
        (
            2,
            SplitLayout::ThreeLeftTwoRightOne,
            vec![Some("p2"), Some("s0"), Some("p1")],
        ),
        (
            3,
            SplitLayout::ThreeLeftTwoRightOne,
            vec![Some("s0"), Some("p2"), Some("p1")],
        ),
    ];
    for (opt_idx, layout, want) in expected {
        let mut st = base_right_pin.clone();
        st.pin_with_option("p2", &modal.options[opt_idx]).unwrap();
        assert_eq!(st.layout, layout, "opt_idx={opt_idx}");
        assert_eq!(slot_threads(&st), want, "opt_idx={opt_idx}");
    }

    let mut base_left_pin = SplitState::with_active_stage("s0");
    base_left_pin
        .pin_with_assignment(
            "p1",
            SlotAssignment {
                layout: SplitLayout::TwoEqual,
                pin_slot: 0,
                stage_slot: 1,
            },
        )
        .unwrap();
    let modal_left = PinSlotPickerModal::for_split(&base_left_pin, "p2", "Pin 2");
    assert_eq!(modal_left.options[2].title, "2+1 · Top-Left");
    assert!(modal_left.options[2].ascii_preview[1].contains("NEW"));
    assert!(modal_left.options[2].ascii_preview[2].contains("STG"));
    assert!(modal_left.options[2].ascii_preview[3].contains("#1"));
    assert_eq!(modal_left.options[3].title, "2+1 · Bottom-Left");
    assert!(modal_left.options[3].ascii_preview[1].contains("#1"));
    assert!(modal_left.options[3].ascii_preview[2].contains("STG"));
    assert!(modal_left.options[3].ascii_preview[3].contains("NEW"));

    let expected_left = [
        (
            0,
            SplitLayout::ThreeLeftOneRightTwo,
            vec![Some("p1"), Some("p2"), Some("s0")],
        ),
        (
            1,
            SplitLayout::ThreeLeftOneRightTwo,
            vec![Some("p1"), Some("s0"), Some("p2")],
        ),
        (
            2,
            SplitLayout::ThreeLeftTwoRightOne,
            vec![Some("p2"), Some("p1"), Some("s0")],
        ),
        (
            3,
            SplitLayout::ThreeLeftTwoRightOne,
            vec![Some("p1"), Some("p2"), Some("s0")],
        ),
    ];
    for (opt_idx, layout, want) in expected_left {
        let mut st = base_left_pin.clone();
        st.pin_with_option("p2", &modal_left.options[opt_idx])
            .unwrap();
        assert_eq!(st.layout, layout, "opt_idx={opt_idx}");
        assert_eq!(slot_threads(&st), want, "opt_idx={opt_idx}");
    }
}

#[test]
fn three_to_four_grid_preserves_existing_pane_positions_and_pin_order() {
    let mut st_12 = SplitState::with_active_stage("s0");
    st_12.pinned = vec!["p1".to_string(), "p2".to_string()];
    st_12.layout = SplitLayout::ThreeLeftOneRightTwo;
    st_12.stage_slot = 2;

    let m_12 = PinSlotPickerModal::for_split(&st_12, "p3", "Pin 3");
    assert!(m_12.options[0].ascii_preview[1].contains("NEW"));
    assert!(m_12.options[0].ascii_preview[1].contains("#2"));
    assert!(m_12.options[0].ascii_preview[3].contains("#1"));
    assert!(m_12.options[0].ascii_preview[3].contains("STG"));

    let mut st_tl = st_12.clone();
    st_tl.pin_with_option("p3", &m_12.options[0]).unwrap();
    assert_eq!(
        slot_threads(&st_tl),
        vec![Some("p3"), Some("p2"), Some("p1"), Some("s0")]
    );
    let mut st_tl_assign = st_12.clone();
    st_tl_assign
        .pin_with_assignment("p3", m_12.options[0].assignment)
        .unwrap();
    assert_eq!(
        slot_threads(&st_tl_assign),
        vec![Some("p3"), Some("p2"), Some("p1"), Some("s0")]
    );

    let mut st_bl = st_12.clone();
    st_bl.pin_with_option("p3", &m_12.options[2]).unwrap();
    assert_eq!(
        slot_threads(&st_bl),
        vec![Some("p1"), Some("p2"), Some("p3"), Some("s0")]
    );

    let mut st_21 = SplitState::with_active_stage("s0");
    st_21.pinned = vec!["p1".to_string(), "p2".to_string()];
    st_21.layout = SplitLayout::ThreeLeftTwoRightOne;
    st_21.stage_slot = 0;

    let m_21 = PinSlotPickerModal::for_split(&st_21, "p3", "Pin 3");
    assert!(m_21.options[3].ascii_preview[1].contains("STG"));
    assert!(m_21.options[3].ascii_preview[1].contains("#2"));
    assert!(m_21.options[3].ascii_preview[3].contains("#1"));
    assert!(m_21.options[3].ascii_preview[3].contains("NEW"));

    let mut st_br = st_21.clone();
    st_br.pin_with_option("p3", &m_21.options[3]).unwrap();
    assert_eq!(
        slot_threads(&st_br),
        vec![Some("s0"), Some("p2"), Some("p1"), Some("p3")]
    );

    let mut st_tr = st_21.clone();
    st_tr.pin_with_option("p3", &m_21.options[1]).unwrap();
    assert_eq!(
        slot_threads(&st_tr),
        vec![Some("s0"), Some("p3"), Some("p1"), Some("p2")]
    );
}

#[test]
fn unpin_collapse_from_two_plus_one_preserves_stage_half() {
    let mut st = SplitState::with_active_stage("s0");
    st.pinned = vec!["p1".to_string(), "p2".to_string()];
    st.layout = SplitLayout::ThreeLeftTwoRightOne;
    st.stage_slot = 1;
    assert!(st.unpin("p2"));
    assert_eq!(st.layout, SplitLayout::TwoEqual);
    assert_eq!(st.stage_slot, 0);
    assert_eq!(slot_threads(&st), vec![Some("s0"), Some("p1")]);

    let mut st_r = SplitState::with_active_stage("s0");
    st_r.pinned = vec!["p1".to_string(), "p2".to_string()];
    st_r.layout = SplitLayout::ThreeLeftTwoRightOne;
    st_r.stage_slot = 2;
    assert!(st_r.unpin("p1"));
    assert_eq!(st_r.layout, SplitLayout::TwoEqual);
    assert_eq!(st_r.stage_slot, 1);
    assert_eq!(slot_threads(&st_r), vec![Some("p2"), Some("s0")]);
}

#[test]
fn pin_unpin_and_unpin_all_sync_active_thread_and_focused_pane() {
    let mut app = build_split_test_app();
    // Start in WRITE Composer on agent a1
    app.request_activate_thread("a1", true);
    assert_eq!(app.active_thread_id(), "a1");
    assert_eq!(app.focused_pane(), FocusedPane::Composer);

    // Pin shell s1 via command palette (opens PinSlotPicker, Enter picks option 0 focusing s1)
    app.execute_sidebar_command(":pin s1");
    assert_eq!(app.top_modal(), Some(ActiveModal::PinSlotPicker));
    assert!(app.handle_key_event(key(KeyCode::Enter)));
    assert_eq!(app.split.focused_thread_id(), Some("s1"));
    assert_eq!(app.active_thread_id(), "s1");
    assert_eq!(app.focused_pane(), FocusedPane::Terminal);

    // Unpin currently focused shell s1 -> collapses to stage a1, syncing active thread & Composer
    app.execute_sidebar_command(":unpin s1");
    assert!(!app.split.is_split());
    assert_eq!(app.split.focused_thread_id(), Some("a1"));
    assert_eq!(app.active_thread_id(), "a1");
    assert_eq!(app.focused_pane(), FocusedPane::Composer);

    // Pin s1 again (now focused on s1 in Terminal), then :unpin-all -> returns focus to stage a1 Composer
    app.execute_sidebar_command(":pin s1");
    assert!(app.handle_key_event(key(KeyCode::Enter)));
    assert_eq!(app.active_thread_id(), "s1");
    assert_eq!(app.focused_pane(), FocusedPane::Terminal);

    app.execute_sidebar_command(":unpin-all");
    assert!(!app.split.is_split());
    assert_eq!(app.split.focused_thread_id(), Some("a1"));
    assert_eq!(app.active_thread_id(), "a1");
    assert_eq!(app.focused_pane(), FocusedPane::Composer);
}
