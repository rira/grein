use std::collections::{BTreeMap, BTreeSet};
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use grein_cli::terminal::port::{ConfigFsPort, InstallStatus, OsFamily, TerminalSetupError};
use grein_cli::terminal::providers::default_providers;
use grein_cli::terminal::TerminalSetupHost;
use grein_core::ThreadKind;
use grein_tui::app::{App, AppAction, FocusedPane};
use grein_tui::engine_port::{HydratedSession, HydratedThread, ThreadMeta, TuiEngineEvent};
use grein_tui::keymap::{BindableAction, KeyChord, Keymap};
use grein_tui::runner::{apply_engine_event, apply_hydrated_session, handle_event};
use grein_tui::terminal::TerminalEnv;
use grein_tui::terminal_decoder::{DecodedInput, TerminalInputDecoder};
use plist::{Dictionary, Value};

#[derive(Debug, Default)]
struct FsState {
    files: BTreeMap<PathBuf, Vec<u8>>,
    running_processes: BTreeSet<String>,
}

struct ContractConfigFs {
    home: PathBuf,
    os: OsFamily,
    state: Mutex<FsState>,
}

impl ContractConfigFs {
    fn new(home: &str, os: OsFamily) -> Self {
        Self {
            home: PathBuf::from(home),
            os,
            state: Mutex::new(FsState::default()),
        }
    }

    fn seed_bytes(&self, path: &str, bytes: &[u8]) {
        self.state
            .lock()
            .expect("lock")
            .files
            .insert(PathBuf::from(path), bytes.to_vec());
    }

    fn read_file(&self, path: &str) -> Option<String> {
        self.state
            .lock()
            .expect("lock")
            .files
            .get(Path::new(path))
            .and_then(|bytes| String::from_utf8(bytes.clone()).ok())
    }

    fn read_bytes_file(&self, path: &str) -> Option<Vec<u8>> {
        self.state
            .lock()
            .expect("lock")
            .files
            .get(Path::new(path))
            .cloned()
    }

    fn terminal_plist_path(&self) -> PathBuf {
        self.home
            .join("Library/Preferences/com.apple.Terminal.plist")
    }
}

impl ConfigFsPort for ContractConfigFs {
    fn home_dir(&self) -> Option<PathBuf> {
        Some(self.home.clone())
    }

    fn xdg_config_home(&self) -> Option<PathBuf> {
        None
    }

    fn os_family(&self) -> OsFamily {
        self.os
    }

    fn exists(&self, path: &Path) -> bool {
        self.state.lock().expect("lock").files.contains_key(path)
    }

    fn read_to_string(&self, path: &Path) -> Result<Option<String>, TerminalSetupError> {
        let maybe_bytes = self.state.lock().expect("lock").files.get(path).cloned();
        match maybe_bytes {
            None => Ok(None),
            Some(bytes) => {
                String::from_utf8(bytes)
                    .map(Some)
                    .map_err(|err| TerminalSetupError::Io {
                        path: path.to_path_buf(),
                        message: err.to_string(),
                    })
            }
        }
    }

    fn read_bytes(&self, path: &Path) -> Result<Option<Vec<u8>>, TerminalSetupError> {
        Ok(self.state.lock().expect("lock").files.get(path).cloned())
    }

    fn write_atomic(&self, path: &Path, content: &str) -> Result<(), TerminalSetupError> {
        self.write_bytes_atomic(path, content.as_bytes())
    }

    fn write_bytes_atomic(&self, path: &Path, bytes: &[u8]) -> Result<(), TerminalSetupError> {
        self.state
            .lock()
            .expect("lock")
            .files
            .insert(path.to_path_buf(), bytes.to_vec());
        Ok(())
    }

    fn copy_file(&self, from: &Path, to: &Path) -> Result<(), TerminalSetupError> {
        let mut guard = self.state.lock().expect("lock");
        let data = guard
            .files
            .get(from)
            .cloned()
            .ok_or_else(|| TerminalSetupError::Io {
                path: from.to_path_buf(),
                message: "source file not found".to_string(),
            })?;
        guard.files.insert(to.to_path_buf(), data);
        Ok(())
    }

    fn remove_file(&self, path: &Path) -> Result<(), TerminalSetupError> {
        self.state.lock().expect("lock").files.remove(path);
        Ok(())
    }

    fn is_process_running(&self, name: &str) -> bool {
        self.state
            .lock()
            .expect("lock")
            .running_processes
            .contains(name)
    }

    fn run_command(&self, program: &str, args: &[&str]) -> Result<String, TerminalSetupError> {
        if program == "defaults" {
            let plist_path = self.terminal_plist_path();
            let mut guard = self.state.lock().expect("lock");
            match args {
                ["read", "com.apple.Terminal", key] => {
                    let bytes = guard.files.get(&plist_path).ok_or_else(|| {
                        TerminalSetupError::CommandFailed {
                            program: program.to_string(),
                            message: "domain does not exist".to_string(),
                        }
                    })?;
                    let value = Value::from_reader(Cursor::new(bytes)).map_err(|err| {
                        TerminalSetupError::CommandFailed {
                            program: program.to_string(),
                            message: err.to_string(),
                        }
                    })?;
                    let str_val = value
                        .as_dictionary()
                        .and_then(|d| d.get(key))
                        .and_then(Value::as_string)
                        .ok_or_else(|| TerminalSetupError::CommandFailed {
                            program: program.to_string(),
                            message: format!("key `{key}` does not exist"),
                        })?;
                    return Ok(format!("{str_val}\n"));
                }
                ["export", "com.apple.Terminal", out_path] => {
                    let bytes = guard.files.get(&plist_path).cloned().ok_or_else(|| {
                        TerminalSetupError::CommandFailed {
                            program: program.to_string(),
                            message: "domain does not exist".to_string(),
                        }
                    })?;
                    guard.files.insert(PathBuf::from(out_path), bytes);
                    return Ok(String::new());
                }
                ["import", "com.apple.Terminal", in_path] => {
                    let bytes = guard
                        .files
                        .get(Path::new(in_path))
                        .cloned()
                        .ok_or_else(|| TerminalSetupError::CommandFailed {
                            program: program.to_string(),
                            message: format!("import file missing: {in_path}"),
                        })?;
                    let value = Value::from_reader(Cursor::new(&bytes)).map_err(|err| {
                        TerminalSetupError::CommandFailed {
                            program: program.to_string(),
                            message: err.to_string(),
                        }
                    })?;
                    let mut encoded = Vec::new();
                    plist::to_writer_binary(&mut encoded, &value).map_err(|err| {
                        TerminalSetupError::CommandFailed {
                            program: program.to_string(),
                            message: err.to_string(),
                        }
                    })?;
                    guard.files.insert(plist_path, encoded);
                    return Ok(String::new());
                }
                _ => {}
            }
        }
        Ok(String::new())
    }
}

fn decode_single_wire(bytes: &[u8]) -> DecodedInput {
    let mut decoder = TerminalInputDecoder::new();
    let mut events = decoder.feed(bytes);
    assert!(
        !decoder.has_pending_esc() && !decoder.has_pending_idle_flush(),
        "setup sequence {bytes:?} must not leave pending ESC/idle state"
    );
    assert_eq!(
        events.len(),
        1,
        "expected exactly 1 decoded event for {bytes:?}, got {events:?}"
    );
    events.pop().unwrap()
}

fn make_meta(id: &str, parent: Option<&str>, kind: ThreadKind) -> ThreadMeta {
    ThreadMeta {
        thread_id: id.to_string(),
        parent_thread_id: parent.map(str::to_string),
        kind,
        ..ThreadMeta::default()
    }
}

fn build_contract_app() -> App {
    let mut app = App::new();
    apply_hydrated_session(
        &mut app,
        &HydratedSession {
            active_thread_id: "c1".to_string(),
            threads: vec![
                HydratedThread {
                    id: "r1".to_string(),
                    title: "Root".to_string(),
                    turns: Vec::new(),
                    custom_name: None,
                    agent_provider: None,
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "c1".to_string(),
                    title: "Child One".to_string(),
                    turns: Vec::new(),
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
            ],
        },
    );
    app.set_focus(FocusedPane::Composer);
    app
}

fn assert_tree_nav_wire(seq: &[u8], expected_code: &str, from: &str, to: &str) {
    let decoded = decode_single_wire(seq);
    let dbg = format!("{:?}", decoded.event);
    assert!(
        dbg.contains(expected_code) && dbg.contains("SHIFT"),
        "expected {expected_code} + SHIFT in {dbg}"
    );
    let mut app = build_contract_app();
    app.switch_thread(from);
    app.set_focus(FocusedPane::Composer);
    handle_event(&mut app, decoded.event).unwrap();
    assert_eq!(
        app.active_thread_id(),
        to,
        "wire {seq:?} ({dbg}) should switch {from} -> {to}"
    );
}

fn assert_split_focus_wire(
    seq: &[u8],
    expected_code: &str,
    expected_action: BindableAction,
    chord_spec: &str,
) {
    let decoded = decode_single_wire(seq);
    let dbg = format!("{:?}", decoded.event);
    assert!(
        dbg.contains(expected_code) && dbg.contains("CONTROL") && dbg.contains("SHIFT"),
        "expected {expected_code} + CONTROL|SHIFT in {dbg}"
    );
    let expected_chord = KeyChord::parse(chord_spec).expect("valid chord spec");
    assert_eq!(
        Keymap::default().chords_for(expected_action),
        &[expected_chord],
        "Keymap::default() must map {expected_action:?} to {chord_spec}"
    );

    // Verify App dispatches this decoded Event through the write-key bindable action path
    let mut app = build_contract_app();
    app.thread_store.threads.push(grein_tui::ThreadItem {
        id: "t-term".to_string(),
        title: "Shell".to_string(),
        custom_name: None,
        anchors: Vec::new(),
    });
    app.thread_store.thread_meta.insert(
        "t-term".to_string(),
        make_meta("t-term", None, ThreadKind::Terminal),
    );
    app.switch_thread("t-term");
    app.set_focus(FocusedPane::Terminal);
    app.pending_actions.clear();
    handle_event(&mut app, decoded.event).unwrap();
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::PtyWrite {
            thread_id: "t-term".to_string(),
            bytes: seq.to_vec(),
        }),
        "decoded {expected_action:?} ({dbg}) must dispatch through execute_focus_pane_direction"
    );
}

fn parse_xml_key_strings(xml: &str) -> Vec<(String, String)> {
    let mut pairs = Vec::new();
    let mut current_key: Option<String> = None;
    for line in xml.lines() {
        let trimmed = line.trim();
        if let Some(k) = trimmed
            .strip_prefix("<key>")
            .and_then(|s| s.strip_suffix("</key>"))
        {
            current_key = Some(k.to_string());
        } else if let Some(v) = trimmed
            .strip_prefix("<string>")
            .and_then(|s| s.strip_suffix("</string>"))
        {
            if let Some(k) = current_key.take() {
                if k.contains("F70") {
                    pairs.push((k, v.replace("\\033", "\x1b")));
                }
            }
        }
    }
    pairs
}

#[test]
fn layer4_apple_terminal_setup_sequences_decode_to_exact_tui_actions() {
    let fs = Arc::new(ContractConfigFs::new("/Users/alice", OsFamily::MacOs));
    let mut basic_profile = Dictionary::new();
    basic_profile.insert("useOptionAsMetaKey".to_string(), Value::Boolean(false));
    let mut window_settings = Dictionary::new();
    window_settings.insert("Basic".to_string(), Value::Dictionary(basic_profile));
    let mut root = Dictionary::new();
    root.insert(
        "Default Window Settings".to_string(),
        Value::String("Basic".to_string()),
    );
    root.insert(
        "Window Settings".to_string(),
        Value::Dictionary(window_settings),
    );
    let mut initial_plist = Vec::new();
    plist::to_writer_binary(&mut initial_plist, &Value::Dictionary(root)).unwrap();
    fs.seed_bytes(
        "/Users/alice/Library/Preferences/com.apple.Terminal.plist",
        &initial_plist,
    );

    let fs_dyn: Arc<dyn ConfigFsPort> = Arc::clone(&fs) as Arc<dyn ConfigFsPort>;
    let host = TerminalSetupHost::new(default_providers(), fs_dyn);
    let env = TerminalEnv::default().with_term_program("Apple_Terminal");
    let receipt = host
        .apply("apple-terminal", &env)
        .expect("apply apple-terminal");
    assert_eq!(receipt.status_after, InstallStatus::Configured);

    let patched_bytes = fs
        .read_bytes_file("/Users/alice/Library/Preferences/com.apple.Terminal.plist")
        .expect("patched plist");
    let patched = Value::from_reader(Cursor::new(&patched_bytes)).expect("decode plist");
    let basic = patched
        .as_dictionary()
        .and_then(|d| d.get("Window Settings"))
        .and_then(Value::as_dictionary)
        .and_then(|ws| ws.get("Basic"))
        .and_then(Value::as_dictionary)
        .expect("Basic profile");
    assert_eq!(
        basic.get("useOptionAsMetaKey").and_then(Value::as_boolean),
        Some(false),
        "apple-terminal setup must preserve opt-out useOptionAsMetaKey=false"
    );

    let bound_keys = basic
        .get("keyMapBoundKeys")
        .and_then(Value::as_dictionary)
        .expect("keyMapBoundKeys");

    let tree_cases = [
        ("$F700", "Up", "c2", "c1"),
        ("$F701", "Down", "c1", "c2"),
        ("$F702", "Left", "c1", "r1"),
        ("$F703", "Right", "r1", "c1"),
    ];
    for (plist_key, code_name, from, to) in tree_cases {
        let seq = bound_keys
            .get(plist_key)
            .and_then(Value::as_string)
            .unwrap_or_else(|| panic!("missing {plist_key} in plist"));
        assert_tree_nav_wire(seq.as_bytes(), code_name, from, to);
    }

    let split_cases = [
        ("^$F700", "Up", BindableAction::FocusPaneUp, "ctrl+shift+up"),
        (
            "^$F701",
            "Down",
            BindableAction::FocusPaneDown,
            "ctrl+shift+down",
        ),
        (
            "^$F702",
            "Left",
            BindableAction::FocusPaneLeft,
            "ctrl+shift+left",
        ),
        (
            "^$F703",
            "Right",
            BindableAction::FocusPaneRight,
            "ctrl+shift+right",
        ),
    ];
    for (plist_key, code_name, action, chord_spec) in split_cases {
        let seq = bound_keys
            .get(plist_key)
            .and_then(Value::as_string)
            .unwrap_or_else(|| panic!("missing {plist_key} in plist"));
        assert_split_focus_wire(seq.as_bytes(), code_name, action, chord_spec);
    }

    let xml = fs
        .read_file("/Users/alice/.config/grein/apple-terminal/grein.terminal")
        .expect("grein.terminal snippet");
    let xml_pairs = parse_xml_key_strings(&xml);
    assert_eq!(xml_pairs.len(), 8);
    for (plist_key, code_name, from, to) in tree_cases {
        let (_, seq) = xml_pairs
            .iter()
            .find(|(k, _)| k == plist_key)
            .unwrap_or_else(|| panic!("missing {plist_key} in grein.terminal XML"));
        assert_tree_nav_wire(seq.as_bytes(), code_name, from, to);
    }
    for (plist_key, code_name, action, chord_spec) in split_cases {
        let (_, seq) = xml_pairs
            .iter()
            .find(|(k, _)| k == plist_key)
            .unwrap_or_else(|| panic!("missing {plist_key} in grein.terminal XML"));
        assert_split_focus_wire(seq.as_bytes(), code_name, action, chord_spec);
    }
}

#[test]
fn layer4_iterm2_setup_keyboard_map_decodes_to_exact_tui_actions() {
    let fs = Arc::new(ContractConfigFs::new("/Users/alice", OsFamily::MacOs));
    let fs_dyn: Arc<dyn ConfigFsPort> = Arc::clone(&fs) as Arc<dyn ConfigFsPort>;
    let host = TerminalSetupHost::new(default_providers(), fs_dyn);
    let env = TerminalEnv::default().with_term_program("iTerm.app");
    let receipt = host.apply("iterm2", &env).expect("apply iterm2");
    assert_eq!(receipt.status_after, InstallStatus::Configured);

    let json_text = fs
        .read_file("/Users/alice/Library/Application Support/iTerm2/DynamicProfiles/grein.json")
        .expect("iterm2 dynamic profile");
    let json: serde_json::Value = serde_json::from_str(&json_text).expect("valid json");
    let profile = &json["Profiles"][0];
    assert_eq!(profile["Option Key Sends"], 2);
    assert_eq!(profile["Right Option Key Sends"], 2);

    let kb_map = profile["Keyboard Map"]
        .as_object()
        .expect("Keyboard Map object");

    let expected_nav = [
        ("0xf700-0x220000", "Up", "c2", "c1"),
        ("0xf701-0x220000", "Down", "c1", "c2"),
        ("0xf702-0x220000", "Left", "c1", "r1"),
        ("0xf703-0x220000", "Right", "r1", "c1"),
    ];
    for (map_key, code_name, from, to) in expected_nav {
        let entry = &kb_map[map_key];
        assert_eq!(entry["Action"], 10, "Action=10 sends ESC + Text");
        let text = entry["Text"].as_str().expect("Text string");
        let wire = format!("\x1b{text}");
        assert_tree_nav_wire(wire.as_bytes(), code_name, from, to);
    }

    // Shift+Enter (0xd-0x20000) sends ESC + "[13;2u" -> Shift+Enter -> Composer newline
    let shift_enter_entry = &kb_map["0xd-0x20000"];
    assert_eq!(shift_enter_entry["Action"], 10);
    let wire_enter = format!("\x1b{}", shift_enter_entry["Text"].as_str().unwrap());
    let decoded_enter = decode_single_wire(wire_enter.as_bytes());
    let dbg_enter = format!("{:?}", decoded_enter.event);
    assert!(
        dbg_enter.contains("Enter") && dbg_enter.contains("SHIFT"),
        "{dbg_enter}"
    );
    let mut app = build_contract_app();
    handle_event(&mut app, decoded_enter.event).unwrap();
    assert_eq!(app.composer.input_buffer, "\n");

    // Option Key Sends = 2 (Esc+) gives immediate Alt+o -> QuickSwitch & Alt+p -> CommandPalette
    let mut app_sw = build_contract_app();
    handle_event(&mut app_sw, decode_single_wire(b"\x1bo").event).unwrap();
    assert!(app_sw.quick_switcher().is_some());

    let mut app_pal = build_contract_app();
    handle_event(&mut app_pal, decode_single_wire(b"\x1bp").event).unwrap();
    assert!(app_pal.is_palette_active());
}

#[test]
fn layer4_tmux_setup_extended_keys_contract_decodes_to_exact_tui_actions() {
    let fs = Arc::new(ContractConfigFs::new("/home/alice", OsFamily::Linux));
    let fs_dyn: Arc<dyn ConfigFsPort> = Arc::clone(&fs) as Arc<dyn ConfigFsPort>;
    let host = TerminalSetupHost::new(default_providers(), fs_dyn);
    let env = TerminalEnv::default().with_tmux("/tmp/tmux-1000/default,123,0");
    let receipt = host.apply("tmux", &env).expect("apply tmux");
    assert_eq!(receipt.status_after, InstallStatus::Configured);

    let snippet = fs
        .read_file("/home/alice/.config/tmux/grein.conf")
        .expect("tmux grein.conf");
    for required in [
        "set -g xterm-keys on",
        "set -g extended-keys always",
        "set -g extended-keys-format csi-u",
        "set -sg escape-time 10",
    ] {
        assert!(
            snippet.contains(required),
            "tmux snippet missing {required:?}:\n{snippet}"
        );
    }

    // QuickSwitch wire forms (CSI-u lowercase+6, uppercase+5, modifyOtherKeys+5)
    for seq in [
        b"\x1b[111;6u".as_slice(),
        b"\x1b[79;5u".as_slice(),
        b"\x1b[27;5;79~".as_slice(),
    ] {
        let mut app = build_contract_app();
        handle_event(&mut app, decode_single_wire(seq).event).unwrap();
        assert!(
            app.quick_switcher().is_some(),
            "tmux wire {seq:?} must open QuickSwitcher"
        );
    }

    // CommandPalette wire forms
    for seq in [
        b"\x1b[112;6u".as_slice(),
        b"\x1b[80;5u".as_slice(),
        b"\x1b[27;5;80~".as_slice(),
    ] {
        let mut app = build_contract_app();
        handle_event(&mut app, decode_single_wire(seq).event).unwrap();
        assert!(
            app.is_palette_active(),
            "tmux wire {seq:?} must open CommandPalette"
        );
    }

    // Shift+Enter wire forms (CSI-u & modifyOtherKeys)
    for seq in [b"\x1b[13;2u".as_slice(), b"\x1b[27;2;13~".as_slice()] {
        let mut app = build_contract_app();
        handle_event(&mut app, decode_single_wire(seq).event).unwrap();
        assert_eq!(
            app.composer.input_buffer, "\n",
            "tmux wire {seq:?} must insert newline"
        );
    }

    // xterm-keys Shift+Arrows & Ctrl+Shift+Arrows
    assert_tree_nav_wire(b"\x1b[1;2A", "Up", "c2", "c1");
    assert_split_focus_wire(
        b"\x1b[1;6C",
        "Right",
        BindableAction::FocusPaneRight,
        "ctrl+shift+right",
    );
}
