use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use crossterm::event::{
    Event, KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use grein_core::ThreadKind;
use grein_tui::app::{App, AppAction, FocusedPane, SidebarView};
use grein_tui::engine_port::{
    HydratedSession, HydratedThread, HydratedTurn, PtyScreenSnapshot, ThreadMeta, TuiEngineEvent,
    WorktreeEntry,
};
use grein_tui::keymap::{BindableAction, KeymapPreset};
use grein_tui::runner::{apply_engine_event, apply_hydrated_session, draw_frame_mut};
use grein_tui::terminal_decoder::TerminalInputDecoder;
use grein_tui::{ClipboardPort, TuiServices};
use ratatui::backend::TestBackend;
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
        Ok("test-clipboard".to_string())
    }

    fn copy_osc52_only(&self, _text: &str) -> bool {
        false
    }

    fn copy_native_only(&self, text: &str) -> Result<String, String> {
        self.copies.lock().unwrap().push(text.to_string());
        Ok("test-clipboard".to_string())
    }

    fn read_clipboard(&self) -> Result<String, String> {
        Ok(String::new())
    }

    fn read_primary(&self) -> Result<String, String> {
        Ok(String::new())
    }
}

#[derive(Debug, Clone, Copy)]
struct TerminalWireProfile {
    name: &'static str,
    ctrl_g: Option<&'static [u8]>,
    colon: Option<&'static [u8]>,
    plain_o: Option<&'static [u8]>,
    plain_w: Option<&'static [u8]>,
    question: Option<&'static [u8]>,
    tab: Option<&'static [u8]>,
    ctrl_shift_p: Option<&'static [u8]>,
    alt_p: Option<&'static [u8]>,
    ctrl_shift_o: Option<&'static [u8]>,
    alt_o: Option<&'static [u8]>,
    ctrl_o: Option<&'static [u8]>,
    ctrl_c: Option<&'static [u8]>,
    ctrl_shift_c: Option<&'static [u8]>,
    cmd_c: Option<&'static [u8]>,
    alt_enter: Option<&'static [u8]>,
    shift_enter: Option<&'static [u8]>,
    shift_up: Option<&'static [u8]>,
    shift_down: Option<&'static [u8]>,
    shift_left: Option<&'static [u8]>,
    shift_right: Option<&'static [u8]>,
    ctrl_shift_up: Option<&'static [u8]>,
    ctrl_shift_down: Option<&'static [u8]>,
    ctrl_shift_left: Option<&'static [u8]>,
    ctrl_shift_right: Option<&'static [u8]>,
    bracket_next: Option<&'static [u8]>,
}

const WIRE_PROFILES: &[TerminalWireProfile] = &[
    TerminalWireProfile {
        name: "AppleTerminalStock",
        ctrl_g: Some(b"\x07"),
        colon: Some(b":"),
        plain_o: Some(b"o"),
        plain_w: Some(b"w"),
        question: Some(b"?"),
        tab: Some(b"\t"),
        ctrl_shift_p: Some(b"\x10"), // Terminal.app drops Shift on Ctrl+Shift+P -> raw Ctrl+P
        alt_p: Some("π".as_bytes()), // Option+P composes UTF-8 pi when OptionAsMeta is off
        ctrl_shift_o: Some(b"\x0f"), // Terminal.app drops Shift on Ctrl+Shift+O -> raw Ctrl+O
        alt_o: Some("ø".as_bytes()), // Option+O composes UTF-8 o-slash when OptionAsMeta is off
        ctrl_o: Some(b"\x0f"),
        ctrl_c: Some(b"\x03"),
        ctrl_shift_c: Some(b"\x03"),
        cmd_c: None, // Intercepted by Terminal.app Edit -> Copy
        alt_enter: Some(b"\r"),
        shift_enter: Some(b"\r"),
        shift_up: Some(b"\x1b[A"), // Stripped Shift on stock Terminal.app
        shift_down: Some(b"\x1b[B"),
        shift_left: Some(b"\x1b[D"),
        shift_right: Some(b"\x1b[C"),
        ctrl_shift_up: None,
        ctrl_shift_down: None,
        ctrl_shift_left: None,
        ctrl_shift_right: None,
        bracket_next: Some(b"]"),
    },
    TerminalWireProfile {
        name: "AppleTerminalSetup",
        ctrl_g: Some(b"\x07"),
        colon: Some(b":"),
        plain_o: Some(b"o"),
        plain_w: Some(b"w"),
        question: Some(b"?"),
        tab: Some(b"\t"),
        ctrl_shift_p: Some(b"\x10"),
        alt_p: Some("π".as_bytes()), // Setup preserves user's opt-out useOptionAsMetaKey=false
        ctrl_shift_o: Some(b"\x0f"),
        alt_o: Some("ø".as_bytes()),
        ctrl_o: Some(b"\x0f"),
        ctrl_c: Some(b"\x03"),
        ctrl_shift_c: Some(b"\x03"),
        cmd_c: None,
        alt_enter: Some(b"\r"),
        shift_enter: Some(b"\r"),
        shift_up: Some(b"\x1b[1;2A"),         // $F700
        shift_down: Some(b"\x1b[1;2B"),       // $F701
        shift_left: Some(b"\x1b[1;2D"),       // $F702
        shift_right: Some(b"\x1b[1;2C"),      // $F703
        ctrl_shift_up: Some(b"\x1b[1;6A"),    // ^$F700
        ctrl_shift_down: Some(b"\x1b[1;6B"),  // ^$F701
        ctrl_shift_left: Some(b"\x1b[1;6D"),  // ^$F702
        ctrl_shift_right: Some(b"\x1b[1;6C"), // ^$F703
        bracket_next: Some(b"]"),
    },
    TerminalWireProfile {
        name: "AppleTerminalMeta",
        ctrl_g: Some(b"\x07"),
        colon: Some(b":"),
        plain_o: Some(b"o"),
        plain_w: Some(b"w"),
        question: Some(b"?"),
        tab: Some(b"\t"),
        ctrl_shift_p: Some(b"\x10"),
        alt_p: Some(b"\x1bp"),
        ctrl_shift_o: Some(b"\x0f"),
        alt_o: Some(b"\x1bo"),
        ctrl_o: Some(b"\x0f"),
        ctrl_c: Some(b"\x03"),
        ctrl_shift_c: Some(b"\x03"),
        cmd_c: None,
        alt_enter: Some(b"\x1b\r"),
        shift_enter: Some(b"\r"),
        shift_up: Some(b"\x1b[A"),
        shift_down: Some(b"\x1b[B"),
        shift_left: Some(b"\x1b[D"),
        shift_right: Some(b"\x1b[C"),
        ctrl_shift_up: None,
        ctrl_shift_down: None,
        ctrl_shift_left: None,
        ctrl_shift_right: None,
        bracket_next: Some(b"]"),
    },
    TerminalWireProfile {
        name: "ITerm2CsiU",
        ctrl_g: Some(b"\x07"),
        colon: Some(b":"),
        plain_o: Some(b"o"),
        plain_w: Some(b"w"),
        question: Some(b"?"),
        tab: Some(b"\t"),
        ctrl_shift_p: Some(b"\x1b[80;5u"),
        alt_p: Some(b"\x1bp"),
        ctrl_shift_o: Some(b"\x1b[79;5u"),
        alt_o: Some(b"\x1bo"),
        ctrl_o: Some(b"\x0f"),
        ctrl_c: Some(b"\x03"),
        ctrl_shift_c: Some(b"\x1b[67;5u"),
        cmd_c: None,
        alt_enter: Some(b"\x1b\r"),
        shift_enter: Some(b"\x1b[13;2u"),
        shift_up: Some(b"\x1b[1;2A"),
        shift_down: Some(b"\x1b[1;2B"),
        shift_left: Some(b"\x1b[1;2D"),
        shift_right: Some(b"\x1b[1;2C"),
        ctrl_shift_up: Some(b"\x1b[1;6A"),
        ctrl_shift_down: Some(b"\x1b[1;6B"),
        ctrl_shift_left: Some(b"\x1b[1;6D"),
        ctrl_shift_right: Some(b"\x1b[1;6C"),
        bracket_next: Some(b"]"),
    },
    TerminalWireProfile {
        name: "GhosttyKitty",
        ctrl_g: Some(b"\x07"),
        colon: Some(b":"),
        plain_o: Some(b"o"),
        plain_w: Some(b"w"),
        question: Some(b"?"),
        tab: Some(b"\t"),
        ctrl_shift_p: Some(b"\x1b[112;6u"),
        alt_p: Some(b"\x1b[112;3u"),
        ctrl_shift_o: Some(b"\x1b[111;6u"),
        alt_o: Some(b"\x1b[111;3u"),
        ctrl_o: Some(b"\x1b[111;5u"),
        ctrl_c: Some(b"\x1b[99;5u"),
        ctrl_shift_c: Some(b"\x1b[99;6u"),
        cmd_c: None,
        alt_enter: Some(b"\x1b[13;3u"),
        shift_enter: Some(b"\x1b[13;2u"),
        shift_up: Some(b"\x1b[1;2A"),
        shift_down: Some(b"\x1b[1;2B"),
        shift_left: Some(b"\x1b[1;2D"),
        shift_right: Some(b"\x1b[1;2C"),
        ctrl_shift_up: Some(b"\x1b[1;6A"),
        ctrl_shift_down: Some(b"\x1b[1;6B"),
        ctrl_shift_left: Some(b"\x1b[1;6D"),
        ctrl_shift_right: Some(b"\x1b[1;6C"),
        bracket_next: Some(b"]"),
    },
    TerminalWireProfile {
        name: "WezTermDefault",
        ctrl_g: Some(b"\x07"),
        colon: Some(b":"),
        plain_o: Some(b"o"),
        plain_w: Some(b"w"),
        question: Some(b"?"),
        tab: Some(b"\t"),
        ctrl_shift_p: Some(b"\x10"),
        alt_p: Some(b"\x1bp"),
        ctrl_shift_o: Some(b"\x0f"),
        alt_o: Some(b"\x1bo"),
        ctrl_o: Some(b"\x0f"),
        ctrl_c: Some(b"\x03"),
        ctrl_shift_c: Some(b"\x03"),
        cmd_c: None,
        alt_enter: Some(b"\x1b\r"),
        shift_enter: Some(b"\r"),
        shift_up: Some(b"\x1b[1;2A"),
        shift_down: Some(b"\x1b[1;2B"),
        shift_left: Some(b"\x1b[1;2D"),
        shift_right: Some(b"\x1b[1;2C"),
        ctrl_shift_up: Some(b"\x1b[1;6A"),
        ctrl_shift_down: Some(b"\x1b[1;6B"),
        ctrl_shift_left: Some(b"\x1b[1;6D"),
        ctrl_shift_right: Some(b"\x1b[1;6C"),
        bracket_next: Some(b"]"),
    },
    TerminalWireProfile {
        name: "WezTermKitty",
        ctrl_g: Some(b"\x07"),
        colon: Some(b":"),
        plain_o: Some(b"o"),
        plain_w: Some(b"w"),
        question: Some(b"?"),
        tab: Some(b"\t"),
        ctrl_shift_p: Some(b"\x1b[112;6u"),
        alt_p: Some(b"\x1b[112;3u"),
        ctrl_shift_o: Some(b"\x1b[111;6u"),
        alt_o: Some(b"\x1b[111;3u"),
        ctrl_o: Some(b"\x1b[111;5u"),
        ctrl_c: Some(b"\x1b[99;5u"),
        ctrl_shift_c: Some(b"\x1b[99;6u"),
        cmd_c: None,
        alt_enter: Some(b"\x1b[13;3u"),
        shift_enter: Some(b"\x1b[13;2u"),
        shift_up: Some(b"\x1b[1;2A"),
        shift_down: Some(b"\x1b[1;2B"),
        shift_left: Some(b"\x1b[1;2D"),
        shift_right: Some(b"\x1b[1;2C"),
        ctrl_shift_up: Some(b"\x1b[1;6A"),
        ctrl_shift_down: Some(b"\x1b[1;6B"),
        ctrl_shift_left: Some(b"\x1b[1;6D"),
        ctrl_shift_right: Some(b"\x1b[1;6C"),
        bracket_next: Some(b"]"),
    },
    TerminalWireProfile {
        name: "AlacrittyKitty",
        ctrl_g: Some(b"\x07"),
        colon: Some(b":"),
        plain_o: Some(b"o"),
        plain_w: Some(b"w"),
        question: Some(b"?"),
        tab: Some(b"\t"),
        ctrl_shift_p: Some(b"\x1b[112;6u"),
        alt_p: Some(b"\x1b[112;3u"),
        ctrl_shift_o: Some(b"\x1b[111;6u"),
        alt_o: Some(b"\x1b[111;3u"),
        ctrl_o: Some(b"\x1b[111;5u"),
        ctrl_c: Some(b"\x1b[99;5u"),
        ctrl_shift_c: Some(b"\x1b[99;6u"),
        cmd_c: None,
        alt_enter: Some(b"\x1b[13;3u"),
        shift_enter: Some(b"\x1b[13;2u"),
        shift_up: Some(b"\x1b[1;2A"),
        shift_down: Some(b"\x1b[1;2B"),
        shift_left: Some(b"\x1b[1;2D"),
        shift_right: Some(b"\x1b[1;2C"),
        ctrl_shift_up: Some(b"\x1b[1;6A"),
        ctrl_shift_down: Some(b"\x1b[1;6B"),
        ctrl_shift_left: Some(b"\x1b[1;6D"),
        ctrl_shift_right: Some(b"\x1b[1;6C"),
        bracket_next: Some(b"]"),
    },
    TerminalWireProfile {
        name: "TmuxExtendedKeys",
        ctrl_g: Some(b"\x07"),
        colon: Some(b":"),
        plain_o: Some(b"o"),
        plain_w: Some(b"w"),
        question: Some(b"?"),
        tab: Some(b"\t"),
        ctrl_shift_p: Some(b"\x1b[80;5u"),
        alt_p: Some(b"\x1bp"),
        ctrl_shift_o: Some(b"\x1b[79;5u"),
        alt_o: Some(b"\x1bo"),
        ctrl_o: Some(b"\x0f"),
        ctrl_c: Some(b"\x03"),
        ctrl_shift_c: Some(b"\x1b[67;5u"),
        cmd_c: None,
        alt_enter: Some(b"\x1b\r"),
        shift_enter: Some(b"\x1b[13;2u"),
        shift_up: Some(b"\x1b[1;2A"),
        shift_down: Some(b"\x1b[1;2B"),
        shift_left: Some(b"\x1b[1;2D"),
        shift_right: Some(b"\x1b[1;2C"),
        ctrl_shift_up: Some(b"\x1b[1;6A"),
        ctrl_shift_down: Some(b"\x1b[1;6B"),
        ctrl_shift_left: Some(b"\x1b[1;6D"),
        ctrl_shift_right: Some(b"\x1b[1;6C"),
        bracket_next: Some(b"]"),
    },
    TerminalWireProfile {
        name: "ZellijKitty",
        ctrl_g: Some(b"\x07"),
        colon: Some(b":"),
        plain_o: Some(b"o"),
        plain_w: Some(b"w"),
        question: Some(b"?"),
        tab: Some(b"\t"),
        ctrl_shift_p: Some(b"\x1b[112;6u"),
        alt_p: Some(b"\x1b[112;3u"),
        ctrl_shift_o: Some(b"\x1b[111;6u"),
        alt_o: Some(b"\x1b[111;3u"),
        ctrl_o: Some(b"\x1b[111;5u"),
        ctrl_c: Some(b"\x1b[99;5u"),
        ctrl_shift_c: Some(b"\x1b[99;6u"),
        cmd_c: None,
        alt_enter: Some(b"\x1b[13;3u"),
        shift_enter: Some(b"\x1b[13;2u"),
        shift_up: Some(b"\x1b[1;2A"),
        shift_down: Some(b"\x1b[1;2B"),
        shift_left: Some(b"\x1b[1;2D"),
        shift_right: Some(b"\x1b[1;2C"),
        ctrl_shift_up: Some(b"\x1b[1;6A"),
        ctrl_shift_down: Some(b"\x1b[1;6B"),
        ctrl_shift_left: Some(b"\x1b[1;6D"),
        ctrl_shift_right: Some(b"\x1b[1;6C"),
        bracket_next: Some(b"]"),
    },
    TerminalWireProfile {
        name: "LinuxXterm",
        ctrl_g: Some(b"\x07"),
        colon: Some(b":"),
        plain_o: Some(b"o"),
        plain_w: Some(b"w"),
        question: Some(b"?"),
        tab: Some(b"\t"),
        ctrl_shift_p: Some(b"\x10"),
        alt_p: Some(b"\x1bp"),
        ctrl_shift_o: Some(b"\x0f"),
        alt_o: Some(b"\x1bo"),
        ctrl_o: Some(b"\x0f"),
        ctrl_c: Some(b"\x03"),
        ctrl_shift_c: Some(b"\x1b[27;5;67~"),
        cmd_c: None,
        alt_enter: Some(b"\x1b\r"),
        shift_enter: Some(b"\x1b[27;2;13~"),
        shift_up: Some(b"\x1b[1;2A"),
        shift_down: Some(b"\x1b[1;2B"),
        shift_left: Some(b"\x1b[1;2D"),
        shift_right: Some(b"\x1b[1;2C"),
        ctrl_shift_up: Some(b"\x1b[1;6A"),
        ctrl_shift_down: Some(b"\x1b[1;6B"),
        ctrl_shift_left: Some(b"\x1b[1;6D"),
        ctrl_shift_right: Some(b"\x1b[1;6C"),
        bracket_next: Some(b"]"),
    },
];

fn decode_wire_events(bytes: &[u8]) -> Vec<Event> {
    let mut decoder = TerminalInputDecoder::new();
    let mut events: Vec<Event> = decoder.feed(bytes).into_iter().map(|d| d.event).collect();
    if let Some(flushed) = decoder.flush_idle() {
        events.push(flushed.event);
    }
    events
}

fn feed_wire_to_app(app: &mut App, bytes: &[u8]) -> usize {
    let mut handled = 0usize;
    for ev in decode_wire_events(bytes) {
        if let Event::Key(key) = ev {
            if app.handle_key_event(key) {
                handled += 1;
            }
        }
    }
    handled
}

fn feed_wire_sequence(app: &mut App, steps: &[Option<&[u8]>]) -> bool {
    let mut all_present = true;
    for step in steps {
        let Some(bytes) = step else {
            all_present = false;
            break;
        };
        feed_wire_to_app(app, bytes);
    }
    all_present
}

fn make_meta(id: &str, parent: Option<&str>, kind: ThreadKind) -> ThreadMeta {
    ThreadMeta {
        thread_id: id.to_string(),
        parent_thread_id: parent.map(str::to_string),
        kind,
        ..ThreadMeta::default()
    }
}

fn build_parity_app() -> (App, Arc<RecordingClipboard>) {
    let clip = RecordingClipboard::new();
    let services = TuiServices::default().with_clipboard(clip.clone());
    let mut app = App::with_services(services);
    apply_hydrated_session(
        &mut app,
        &HydratedSession {
            active_thread_id: "c1".to_string(),
            threads: vec![
                HydratedThread {
                    id: "r1".to_string(),
                    title: "Root One".to_string(),
                    turns: vec![HydratedTurn {
                        id: "u1".to_string(),
                        role: "User".to_string(),
                        content: "check".to_string(),
                    }],
                    custom_name: None,
                    agent_provider: None,
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "c1".to_string(),
                    title: "Child One".to_string(),
                    turns: vec![HydratedTurn {
                        id: "a1".to_string(),
                        role: "Assistant".to_string(),
                        content: "copy_target_token".to_string(),
                    }],
                    custom_name: None,
                    agent_provider: None,
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "c2".to_string(),
                    title: "Child Two".to_string(),
                    turns: Vec::new(),
                    custom_name: None,
                    agent_provider: None,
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
                make_meta("r1", None, ThreadKind::Agent),
                make_meta("c1", Some("r1"), ThreadKind::Agent),
                make_meta("c2", Some("r1"), ThreadKind::Agent),
                make_meta("s1", Some("r1"), ThreadKind::Terminal),
            ],
        },
    );
    app.worktree_panel.worktrees = vec![WorktreeEntry {
        path: "/repo/wt-main".to_string(),
        repo_root: "/repo".to_string(),
        repo_name: "repo".to_string(),
        branch: Some("main".to_string()),
        head_short: Some("abc1234".to_string()),
        is_primary: true,
        is_detached: false,
        is_grein_managed: false,
        dirty_count: 0,
        added_lines: 0,
        deleted_lines: 0,
        attached_thread_ids: Vec::new(),
    }];
    app.set_focus(FocusedPane::Composer);
    (app, clip)
}

fn attach_collapsed_tool_card(app: &mut App, thread_id: &str) {
    apply_engine_event(
        app,
        TuiEngineEvent::ToolInvoked {
            thread_id: thread_id.to_string(),
            tool_name: "read_file".to_string(),
            tool_call_id: Some("tc-parity".to_string()),
            summary: Some("src/lib.rs".to_string()),
            started_at_ms: None,
        },
    );
    apply_engine_event(
        app,
        TuiEngineEvent::ToolResult {
            thread_id: thread_id.to_string(),
            tool_name: "read_file".to_string(),
            output: "1\n2\n3\n4\n5\n6".to_string(),
            tool_call_id: Some("tc-parity".to_string()),
            is_error: false,
            completed_at_ms: None,
        },
    );
}

fn create_active_transcript_selection(app: &mut App) {
    let mut term = Terminal::new(TestBackend::new(100, 24)).unwrap();
    draw_frame_mut(&mut term, app).unwrap();
    let inner = app
        .interaction
        .pane_rects
        .right_inner
        .expect("right_inner rect");
    let target_y = (inner.y..inner.y + inner.height)
        .find(|&y| {
            let line: String = (inner.x..inner.x + inner.width)
                .map(|x| term.backend().buffer()[(x, y)].symbol())
                .collect();
            line.contains("copy_target_token")
        })
        .expect("copy_target_token rendered in transcript");
    let row_text: String = (inner.x..inner.x + inner.width)
        .map(|x| term.backend().buffer()[(x, target_y)].symbol())
        .collect();
    let offset = row_text.find("copy_target_token").unwrap();
    let col_start = inner.x + row_text[..offset].chars().count() as u16;
    let col_end = col_start + "copy_target_token".chars().count() as u16 - 1;
    assert!(app.handle_mouse_event(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: col_start,
        row: target_y,
        modifiers: KeyModifiers::NONE,
    }));
    assert!(app.handle_mouse_event(MouseEvent {
        kind: MouseEventKind::Drag(MouseButton::Left),
        column: col_end,
        row: target_y,
        modifiers: KeyModifiers::NONE,
    }));
    assert!(app.handle_mouse_event(MouseEvent {
        kind: MouseEventKind::Up(MouseButton::Left),
        column: col_end,
        row: target_y,
        modifiers: KeyModifiers::NONE,
    }));
    assert!(app.has_copyable_selection());
}

fn setup_split_two_panes(app: &mut App) {
    app.execute_sidebar_command(":pin r1 2");
    app.request_activate_thread("c1", true);
    let mut term = Terminal::new(TestBackend::new(110, 26)).unwrap();
    draw_frame_mut(&mut term, app).unwrap();
    assert!(app.split.is_split());
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CoreCapability {
    EnterManage,
    CommandPalette,
    QuickSwitch,
    CopySelection,
    ToggleCards,
    SplitFocusCycle,
    TreeNavigation,
    QuickSwitchPin,
    Help,
}

impl CoreCapability {
    const ALL: &'static [Self] = &[
        Self::EnterManage,
        Self::CommandPalette,
        Self::QuickSwitch,
        Self::CopySelection,
        Self::ToggleCards,
        Self::SplitFocusCycle,
        Self::TreeNavigation,
        Self::QuickSwitchPin,
        Self::Help,
    ];
}

fn try_capability(profile: &TerminalWireProfile, cap: CoreCapability) -> bool {
    match cap {
        CoreCapability::EnterManage => {
            let Some(bytes) = profile.ctrl_g else {
                return false;
            };
            let (mut app, _) = build_parity_app();
            assert_eq!(app.focused_pane(), FocusedPane::Composer);
            feed_wire_to_app(&mut app, bytes);
            app.focused_pane() == FocusedPane::Tree
        }
        CoreCapability::CommandPalette => {
            let candidates: [&[Option<&[u8]>]; 3] = [
                &[profile.ctrl_shift_p],
                &[profile.alt_p],
                &[profile.ctrl_g, profile.colon],
            ];
            candidates.iter().any(|seq| {
                let (mut app, _) = build_parity_app();
                feed_wire_sequence(&mut app, seq) && app.is_palette_active()
            })
        }
        CoreCapability::QuickSwitch => {
            let candidates: [&[Option<&[u8]>]; 3] = [
                &[profile.ctrl_shift_o],
                &[profile.alt_o],
                &[profile.ctrl_g, profile.plain_o],
            ];
            candidates.iter().any(|seq| {
                let (mut app, _) = build_parity_app();
                feed_wire_sequence(&mut app, seq) && app.quick_switcher().is_some()
            })
        }
        CoreCapability::CopySelection => {
            let candidates = [profile.cmd_c, profile.ctrl_shift_c, profile.ctrl_c];
            candidates.iter().any(|opt_bytes| {
                let Some(bytes) = opt_bytes else {
                    return false;
                };
                let (mut app, clip) = build_parity_app();
                create_active_transcript_selection(&mut app);
                feed_wire_to_app(&mut app, bytes);
                !app.has_copyable_selection()
                    && app.interaction.last_copied_text.as_deref() == Some("copy_target_token")
                    && clip.copies() == vec!["copy_target_token".to_string()]
            })
        }
        CoreCapability::ToggleCards => {
            let Some(bytes) = profile.ctrl_o else {
                return false;
            };
            let (mut app, _) = build_parity_app();
            attach_collapsed_tool_card(&mut app, "c1");
            feed_wire_to_app(&mut app, bytes);
            app.interaction
                .status_notice
                .as_deref()
                .is_some_and(|s| s.contains("Expanded"))
        }
        CoreCapability::SplitFocusCycle => {
            let candidates: [&[Option<&[u8]>]; 3] = [
                &[profile.ctrl_shift_left],
                &[profile.ctrl_shift_right],
                &[profile.ctrl_g, profile.plain_w],
            ];
            candidates.iter().any(|seq| {
                let (mut app, _) = build_parity_app();
                setup_split_two_panes(&mut app);
                let before = app.split.focused_pane;
                feed_wire_sequence(&mut app, seq) && app.split.focused_pane != before
            })
        }
        CoreCapability::TreeNavigation => {
            let candidates: [&[Option<&[u8]>]; 2] = [
                &[profile.shift_down],
                &[profile.ctrl_g, profile.bracket_next],
            ];
            candidates.iter().any(|seq| {
                let (mut app, _) = build_parity_app();
                assert_eq!(app.active_thread_id(), "c1");
                feed_wire_sequence(&mut app, seq) && app.active_thread_id() == "c2"
            })
        }
        CoreCapability::QuickSwitchPin => {
            let open_candidates: [&[Option<&[u8]>]; 3] = [
                &[profile.ctrl_shift_o],
                &[profile.alt_o],
                &[profile.ctrl_g, profile.plain_o],
            ];
            let pin_candidates = [profile.alt_enter, profile.tab];
            open_candidates.iter().any(|open_seq| {
                pin_candidates.iter().any(|pin_bytes| {
                    let Some(pin_b) = pin_bytes else {
                        return false;
                    };
                    let (mut app, _) = build_parity_app();
                    if !feed_wire_sequence(&mut app, open_seq) || app.quick_switcher().is_none() {
                        return false;
                    }
                    feed_wire_to_app(&mut app, pin_b);
                    app.quick_switcher().is_none() && app.pin_slot_picker().is_some()
                })
            })
        }
        CoreCapability::Help => {
            let Some(ctrl_g) = profile.ctrl_g else {
                return false;
            };
            let Some(qmark) = profile.question else {
                return false;
            };
            let (mut app, _) = build_parity_app();
            feed_wire_to_app(&mut app, ctrl_g);
            feed_wire_to_app(&mut app, qmark);
            app.is_help_active()
        }
    }
}

#[test]
fn layer1_wire_profile_registry_decodes_expected_platform_differences() {
    assert_eq!(WIRE_PROFILES.len(), 11);

    let apple_stock = WIRE_PROFILES
        .iter()
        .find(|p| p.name == "AppleTerminalStock")
        .unwrap();
    assert_eq!(apple_stock.cmd_c, None);
    assert_eq!(
        decode_wire_events(apple_stock.alt_o.unwrap()),
        vec![Event::Key(KeyEvent::new(
            KeyCode::Char('ø'),
            KeyModifiers::NONE
        ))]
    );
    assert_eq!(
        decode_wire_events(apple_stock.ctrl_shift_o.unwrap()),
        vec![Event::Key(KeyEvent::new(
            KeyCode::Char('o'),
            KeyModifiers::CONTROL
        ))]
    );
    assert_eq!(
        decode_wire_events(apple_stock.shift_up.unwrap()),
        vec![Event::Key(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE))]
    );

    let apple_setup = WIRE_PROFILES
        .iter()
        .find(|p| p.name == "AppleTerminalSetup")
        .unwrap();
    assert_eq!(
        decode_wire_events(apple_setup.shift_up.unwrap()),
        vec![Event::Key(KeyEvent::new(KeyCode::Up, KeyModifiers::SHIFT))]
    );
    assert_eq!(
        decode_wire_events(apple_setup.shift_down.unwrap()),
        vec![Event::Key(KeyEvent::new(
            KeyCode::Down,
            KeyModifiers::SHIFT
        ))]
    );
    assert_eq!(
        decode_wire_events(apple_setup.shift_left.unwrap()),
        vec![Event::Key(KeyEvent::new(
            KeyCode::Left,
            KeyModifiers::SHIFT
        ))]
    );
    assert_eq!(
        decode_wire_events(apple_setup.shift_right.unwrap()),
        vec![Event::Key(KeyEvent::new(
            KeyCode::Right,
            KeyModifiers::SHIFT
        ))]
    );
    assert_eq!(
        decode_wire_events(apple_setup.ctrl_shift_up.unwrap()),
        vec![Event::Key(KeyEvent::new(
            KeyCode::Up,
            KeyModifiers::CONTROL | KeyModifiers::SHIFT
        ))]
    );
    assert_eq!(
        decode_wire_events(apple_setup.ctrl_shift_down.unwrap()),
        vec![Event::Key(KeyEvent::new(
            KeyCode::Down,
            KeyModifiers::CONTROL | KeyModifiers::SHIFT
        ))]
    );
    assert_eq!(
        decode_wire_events(apple_setup.ctrl_shift_left.unwrap()),
        vec![Event::Key(KeyEvent::new(
            KeyCode::Left,
            KeyModifiers::CONTROL | KeyModifiers::SHIFT
        ))]
    );
    assert_eq!(
        decode_wire_events(apple_setup.ctrl_shift_right.unwrap()),
        vec![Event::Key(KeyEvent::new(
            KeyCode::Right,
            KeyModifiers::CONTROL | KeyModifiers::SHIFT
        ))]
    );
    assert_eq!(
        decode_wire_events(apple_setup.alt_o.unwrap()),
        vec![Event::Key(KeyEvent::new(
            KeyCode::Char('ø'),
            KeyModifiers::NONE
        ))]
    );

    let apple_meta = WIRE_PROFILES
        .iter()
        .find(|p| p.name == "AppleTerminalMeta")
        .unwrap();
    assert_eq!(
        decode_wire_events(apple_meta.alt_o.unwrap()),
        vec![Event::Key(KeyEvent::new(
            KeyCode::Char('o'),
            KeyModifiers::ALT
        ))]
    );

    // Ensure Shift+Enter across CSI-u / modifyOtherKeys profiles decodes to Shift+Enter
    for name in [
        "ITerm2CsiU",
        "GhosttyKitty",
        "WezTermKitty",
        "AlacrittyKitty",
        "TmuxExtendedKeys",
        "ZellijKitty",
        "LinuxXterm",
    ] {
        let profile = WIRE_PROFILES.iter().find(|p| p.name == name).unwrap();
        assert_eq!(
            decode_wire_events(profile.shift_enter.unwrap()),
            vec![Event::Key(KeyEvent::new(
                KeyCode::Enter,
                KeyModifiers::SHIFT
            ))],
            "Shift+Enter failed for {name}"
        );
    }
}

#[test]
fn layer2_exhaustive_reachability_invariant_across_all_wire_profiles() {
    for profile in WIRE_PROFILES {
        for &cap in CoreCapability::ALL {
            assert!(
                try_capability(profile, cap),
                "Profile '{}' has NO reachable wire path for capability {cap:?}",
                profile.name
            );
        }
    }

    // Sanity check: on AppleTerminalStock, direct Ctrl+Shift+O collides with Ctrl+O (ToggleCards)
    // and Option+O inserts 'ø' rather than opening QuickSwitcher — leader `Ctrl+G o` is what rescues it.
    let stock = WIRE_PROFILES
        .iter()
        .find(|p| p.name == "AppleTerminalStock")
        .unwrap();
    let (mut app, _) = build_parity_app();
    feed_wire_to_app(&mut app, stock.ctrl_shift_o.unwrap());
    assert!(app.quick_switcher().is_none());
    feed_wire_to_app(&mut app, stock.alt_o.unwrap());
    assert!(app.quick_switcher().is_none());
    assert_eq!(app.composer.input_buffer, "ø");
    feed_wire_to_app(&mut app, stock.ctrl_g.unwrap());
    feed_wire_to_app(&mut app, stock.plain_o.unwrap());
    assert!(app.quick_switcher().is_some());
}

#[test]
fn layer3_mode_and_shadowing_dispatch_matrix() {
    // 1. Uppercase mod-5 CSI-u and modifyOtherKeys across WRITE·AGENT, WRITE·SHELL, MANAGE·GREIN, MANAGE·WORKTREES
    for (seq, expects_switcher) in [
        (b"\x1b[79;5u".as_slice(), true),
        (b"\x1b[27;5;79~".as_slice(), true),
        (b"\x1b[80;5u".as_slice(), false),
        (b"\x1b[27;5;80~".as_slice(), false),
    ] {
        for mode_idx in 0..4 {
            let (mut app, _) = build_parity_app();
            match mode_idx {
                0 => app.set_focus(FocusedPane::Composer),
                1 => {
                    app.switch_thread("s1");
                    app.set_focus(FocusedPane::Terminal);
                }
                2 => app.set_focus(FocusedPane::Tree),
                3 => {
                    app.set_focus(FocusedPane::Tree);
                    app.worktree_panel.sidebar_view = SidebarView::Worktrees;
                }
                _ => unreachable!(),
            }
            feed_wire_to_app(&mut app, seq);
            if expects_switcher {
                assert!(
                    app.quick_switcher().is_some(),
                    "mode {mode_idx} failed to open QuickSwitcher for {seq:?}"
                );
                assert!(!app.is_palette_active());
            } else {
                assert!(
                    app.is_palette_active(),
                    "mode {mode_idx} failed to open CommandPalette for {seq:?}"
                );
                assert!(app.quick_switcher().is_none());
            }
        }
    }

    // CapsLock active (mod 69 = 1 + 4(Ctrl) + 64(CapsLock)) must NOT infer Shift
    for seq in [b"\x1b[79;69u".as_slice(), b"\x1b[27;69;79~".as_slice()] {
        let (mut app, _) = build_parity_app();
        attach_collapsed_tool_card(&mut app, "c1");
        feed_wire_to_app(&mut app, seq);
        assert!(
            app.quick_switcher().is_none(),
            "CapsLock must not trigger QuickSwitch"
        );
        assert!(
            app.interaction
                .status_notice
                .as_deref()
                .is_some_and(|s| s.contains("Expanded")),
            "CapsLock Ctrl+O must trigger ToggleCards for {seq:?}"
        );
    }

    // 2. Alt+o / Alt+p emit immediately without SS3/DCS stall across all 4 modes
    for (seq, expects_switcher) in [(b"\x1bo".as_slice(), true), (b"\x1bp".as_slice(), false)] {
        let mut decoder = TerminalInputDecoder::new();
        let immediate = decoder.feed(seq);
        assert_eq!(
            immediate.len(),
            1,
            "Alt+{seq:?} must decode immediately in feed()"
        );
        assert!(!decoder.has_pending_idle_flush());
        assert!(!decoder.has_pending_esc());

        for mode_idx in 0..4 {
            let (mut app, _) = build_parity_app();
            match mode_idx {
                0 => app.set_focus(FocusedPane::Composer),
                1 => {
                    app.switch_thread("s1");
                    app.set_focus(FocusedPane::Terminal);
                }
                2 => app.set_focus(FocusedPane::Tree),
                3 => {
                    app.set_focus(FocusedPane::Tree);
                    app.worktree_panel.sidebar_view = SidebarView::Worktrees;
                }
                _ => unreachable!(),
            }
            feed_wire_to_app(&mut app, seq);
            if expects_switcher {
                assert!(app.quick_switcher().is_some());
            } else {
                assert!(app.is_palette_active());
            }
        }
    }

    // Contrast: uppercase \x1bO / \x1bP wait for idle and flush cleanly without wedging
    for seq in [b"\x1bO".as_slice(), b"\x1bP".as_slice()] {
        let mut decoder = TerminalInputDecoder::new();
        assert!(decoder.feed(seq).is_empty());
        assert!(decoder.has_pending_idle_flush());
        assert!(decoder.flush_idle().is_some());
        assert!(!decoder.has_pending_idle_flush());
        assert_eq!(decoder.feed(b"a").len(), 1);
    }

    // 3. Ctrl+G o in both MANAGE · GREIN and MANAGE · WORKTREES
    {
        let (mut app, _) = build_parity_app();
        feed_wire_to_app(&mut app, b"\x07");
        assert_eq!(app.focused_pane(), FocusedPane::Tree);
        assert_eq!(app.worktree_panel.sidebar_view, SidebarView::Grein);
        feed_wire_to_app(&mut app, b"o");
        assert!(app.quick_switcher().is_some());
    }
    {
        let (mut app, _) = build_parity_app();
        feed_wire_to_app(&mut app, b"\x07");
        feed_wire_to_app(&mut app, b"\t"); // Grein -> Worktrees
        assert_eq!(app.worktree_panel.sidebar_view, SidebarView::Worktrees);
        feed_wire_to_app(&mut app, b"o");
        assert!(app.quick_switcher().is_some());
    }

    // 4. Ctrl+C copy vs SIGINT vs cancel/clear/quit
    // 4a. Active selection in WRITE · AGENT copies instead of cancelling busy turn
    {
        let (mut app, clip) = build_parity_app();
        create_active_transcript_selection(&mut app);
        app.thread_store
            .thread_statuses
            .insert("c1".to_string(), "streaming".to_string());
        app.pending_actions.clear();
        feed_wire_to_app(&mut app, b"\x03");
        assert_eq!(clip.copies(), vec!["copy_target_token".to_string()]);
        assert!(!app.has_copyable_selection());
        assert!(app.pending_actions.is_empty());
    }
    // 4b. In live WRITE · SHELL: Ctrl+Shift+C copies selection, while Ctrl+C ALWAYS forwards SIGINT (\x03)
    {
        let (mut app, clip) = build_parity_app();
        app.switch_thread("s1");
        app.set_focus(FocusedPane::Terminal);
        let mut term = Terminal::new(TestBackend::new(100, 24)).unwrap();
        draw_frame_mut(&mut term, &mut app).unwrap();
        let inner = app.interaction.pane_rects.right_inner.unwrap();
        let mut snap = PtyScreenSnapshot {
            rows: inner.height,
            cols: inner.width,
            ..PtyScreenSnapshot::default()
        };
        let text = "pty_copy_token";
        let mut row = vec![grein_tui::engine_port::PtyCell::default(); inner.width as usize];
        for (i, ch) in text.chars().enumerate() {
            row[i].contents = ch.to_string();
        }
        snap.cells = vec![
            vec![grein_tui::engine_port::PtyCell::default(); inner.width as usize];
            inner.height as usize
        ];
        snap.cells[0] = row;
        app.thread_store.pty_screens.insert("s1".to_string(), snap);
        draw_frame_mut(&mut term, &mut app).unwrap();
        assert!(app.handle_mouse_event(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: inner.x,
            row: inner.y,
            modifiers: KeyModifiers::NONE,
        }));
        assert!(app.handle_mouse_event(MouseEvent {
            kind: MouseEventKind::Drag(MouseButton::Left),
            column: inner.x + text.len() as u16 - 1,
            row: inner.y,
            modifiers: KeyModifiers::NONE,
        }));
        assert!(app.handle_mouse_event(MouseEvent {
            kind: MouseEventKind::Up(MouseButton::Left),
            column: inner.x + text.len() as u16 - 1,
            row: inner.y,
            modifiers: KeyModifiers::NONE,
        }));
        assert!(app.has_copyable_selection());
        app.pending_actions.clear();

        // Ctrl+C with active selection in live shell STILL sends SIGINT (\x03) and keeps selection
        feed_wire_to_app(&mut app, b"\x03");
        assert!(clip.copies().is_empty());
        assert!(app.has_copyable_selection());
        assert_eq!(
            app.pending_actions.pop_front(),
            Some(AppAction::PtyWrite {
                thread_id: "s1".to_string(),
                bytes: b"\x03".to_vec(),
            })
        );

        // Ctrl+Shift+C copies active selection in live shell without forwarding to PTY
        assert!(app.handle_key_event(KeyEvent::new(
            KeyCode::Char('C'),
            KeyModifiers::CONTROL | KeyModifiers::SHIFT,
        )));
        assert_eq!(clip.copies(), vec![text.to_string()]);
        assert!(!app.has_copyable_selection());
        assert!(app.pending_actions.is_empty());

        // 4c. Without selection in WRITE · SHELL, Ctrl+C sends raw SIGINT (b"\x03") to PTY
        feed_wire_to_app(&mut app, b"\x03");
        assert_eq!(
            app.pending_actions.pop_front(),
            Some(AppAction::PtyWrite {
                thread_id: "s1".to_string(),
                bytes: b"\x03".to_vec(),
            })
        );
    }
    // 4d. Without selection in WRITE · AGENT (busy / buffer / empty) and MANAGE
    {
        let (mut app, _) = build_parity_app();
        app.thread_store
            .thread_statuses
            .insert("c1".to_string(), "streaming".to_string());
        feed_wire_to_app(&mut app, b"\x03");
        assert_eq!(
            app.pending_actions.pop_front(),
            Some(AppAction::CancelTurn {
                thread_id: "c1".to_string(),
            })
        );
        app.thread_store
            .thread_statuses
            .insert("c1".to_string(), "idle".to_string());
        app.thread_store.cancelling_threads.remove("c1");
        app.composer.input_buffer = "draft".to_string();
        app.composer.cursor_position = 5;
        feed_wire_to_app(&mut app, b"\x03");
        assert!(app.composer.input_buffer.is_empty());
        feed_wire_to_app(&mut app, b"\x03");
        assert!(!app.should_quit());
        assert_eq!(
            app.interaction.status_notice.as_deref(),
            Some("Use /:quit (or :q) to exit")
        );
        feed_wire_to_app(&mut app, b"\x07");
        feed_wire_to_app(&mut app, b"\x03");
        assert!(app.modals.quit_confirm().is_some());
        feed_wire_to_app(&mut app, b"y");
        assert!(app.should_quit());
    }

    // 5. Tab pin in QuickSwitcher vs Tab in MANAGE
    {
        let (mut app, _) = build_parity_app();
        feed_wire_to_app(&mut app, b"\x07");
        feed_wire_to_app(&mut app, b"o");
        assert!(app.quick_switcher().is_some());
        feed_wire_to_app(&mut app, b"\t");
        assert!(app.quick_switcher().is_none());
        assert!(app.pin_slot_picker().is_some());
        feed_wire_to_app(&mut app, b"\x1b");
        assert!(app.pin_slot_picker().is_none());
        assert_eq!(app.focused_pane(), FocusedPane::Tree);
        assert_eq!(app.worktree_panel.sidebar_view, SidebarView::Grein);
        feed_wire_to_app(&mut app, b"\t");
        assert_eq!(app.worktree_panel.sidebar_view, SidebarView::Worktrees);
    }

    // 6. Modal shadowing: QuickSwitcher / Palette / Help capture keys without leaking to underlying pane
    {
        let (mut app, _) = build_parity_app();
        feed_wire_to_app(&mut app, b"\x1bo");
        assert!(app.quick_switcher().is_some());
        feed_wire_to_app(&mut app, b"\x07"); // Ctrl+G must not focus Tree behind modal
        assert_eq!(app.focused_pane(), FocusedPane::Composer);
        assert!(app.quick_switcher().is_some());
        feed_wire_to_app(&mut app, b"\x1b");
        assert!(app.quick_switcher().is_none());
    }

    // 7. WRITE · SHELL normal vs alternate_screen passthrough
    {
        let (mut app, _) = build_parity_app();
        app.switch_thread("s1");
        app.set_focus(FocusedPane::Terminal);
        app.thread_store.pty_screens.insert(
            "s1".to_string(),
            PtyScreenSnapshot {
                alternate_screen: true,
                ..PtyScreenSnapshot::default()
            },
        );
        app.pending_actions.clear();
        // Shift+Up in alt-screen forwards to PTY instead of switching threads
        feed_wire_to_app(&mut app, b"\x1b[1;2A");
        assert_eq!(app.active_thread_id(), "s1");
        assert_eq!(
            app.pending_actions.pop_front(),
            Some(AppAction::PtyWrite {
                thread_id: "s1".to_string(),
                bytes: b"\x1b[1;2A".to_vec(),
            })
        );
        // Gateways (Alt+O, Alt+P, Ctrl+G) still work in alt-screen
        feed_wire_to_app(&mut app, b"\x1bo");
        assert!(app.quick_switcher().is_some());
        feed_wire_to_app(&mut app, b"\x1b");
        feed_wire_to_app(&mut app, b"\x07");
        assert_eq!(app.focused_pane(), FocusedPane::Tree);
    }

    let _ = (
        KeymapPreset::MacOs,
        BindableAction::QuickSwitch,
        BTreeMap::<String, String>::new(),
    );
}

#[test]
fn help_modal_reads_split_focus_keys_dynamically_and_fits_110x30() {
    let mut app = App::new();
    app.modals.active = Some(grein_tui::app::OverlayModal::Help(Default::default()));
    let mut term = Terminal::new(TestBackend::new(110, 30)).unwrap();
    draw_frame_mut(&mut term, &mut app).unwrap();
    assert_eq!(
        app.modals.help().map_or(0, |h| h.max_scroll),
        0,
        "default help modal must fit 110x30"
    );
    let default_screen: String = {
        let buf = term.backend().buffer();
        let mut s = String::new();
        for y in 0..buf.area.height {
            for x in 0..buf.area.width {
                s.push_str(buf[(x, y)].symbol());
            }
            s.push('\n');
        }
        s
    };
    assert!(
        default_screen.contains("Ctrl+Shift+Arrows"),
        "{default_screen}"
    );
    assert!(
        default_screen.contains("Ctrl+Shift+P / Alt+P"),
        "{default_screen}"
    );
    assert!(
        default_screen.contains("Ctrl+Shift+O / Alt+O"),
        "{default_screen}"
    );
    assert!(
        default_screen.contains("s, p, w, :, /, ?, z, o"),
        "{default_screen}"
    );
    assert!(default_screen.contains("/:mouse"), "{default_screen}");
    assert!(default_screen.contains("Fn+drag"), "{default_screen}");

    // Customizing split-focus bindings updates the help modal row dynamically
    app.ui_prefs
        .keymap
        .bind(BindableAction::FocusNextPane, "f8")
        .unwrap();
    draw_frame_mut(&mut term, &mut app).unwrap();
    assert_eq!(app.modals.help().map_or(0, |h| h.max_scroll), 0);
    let custom_screen: String = {
        let buf = term.backend().buffer();
        let mut s = String::new();
        for y in 0..buf.area.height {
            for x in 0..buf.area.width {
                s.push_str(buf[(x, y)].symbol());
            }
            s.push('\n');
        }
        s
    };
    assert!(
        custom_screen.contains("Ctrl+Shift+Arrows, F8"),
        "help modal must read FocusNextPane dynamically from state.ui_prefs.keymap:\n{custom_screen}"
    );
}
