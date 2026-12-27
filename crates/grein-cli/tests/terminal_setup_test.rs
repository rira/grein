use std::collections::{BTreeMap, BTreeSet};
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use assert_cmd::Command;
use grein_cli::terminal::port::{ConfigFsPort, InstallStatus, OsFamily, TerminalSetupError};
use grein_cli::terminal::providers::default_providers;
use grein_cli::terminal::TerminalSetupHost;
use grein_tui::terminal::{TerminalEnv, TerminalKind};
use plist::{Dictionary, Value};

#[derive(Debug, Default)]
struct FsState {
    files: BTreeMap<PathBuf, Vec<u8>>,
    running_processes: BTreeSet<String>,
    recorded_commands: Vec<(String, Vec<String>)>,
    command_outputs: BTreeMap<(String, Vec<String>), String>,
    fail_defaults_export: bool,
    live_export_bytes: Option<Vec<u8>>,
}

struct InMemoryConfigFs {
    home: Option<PathBuf>,
    xdg: Option<PathBuf>,
    os: OsFamily,
    state: Mutex<FsState>,
}

impl InMemoryConfigFs {
    fn new(home: &str, xdg: Option<&str>, os: OsFamily) -> Self {
        Self {
            home: Some(PathBuf::from(home)),
            xdg: xdg.map(PathBuf::from),
            os,
            state: Mutex::new(FsState::default()),
        }
    }

    fn seed_file(&self, path: &str, content: &str) {
        self.state
            .lock()
            .expect("lock")
            .files
            .insert(PathBuf::from(path), content.as_bytes().to_vec());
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

    fn has_file(&self, path: &str) -> bool {
        self.state
            .lock()
            .expect("lock")
            .files
            .contains_key(Path::new(path))
    }

    fn set_running(&self, process: &str, running: bool) {
        let mut guard = self.state.lock().expect("lock");
        if running {
            guard.running_processes.insert(process.to_string());
        } else {
            guard.running_processes.remove(process);
        }
    }

    fn set_fail_defaults_export(&self, fail: bool) {
        self.state.lock().expect("lock").fail_defaults_export = fail;
    }

    fn recorded_commands(&self) -> Vec<(String, Vec<String>)> {
        self.state.lock().expect("lock").recorded_commands.clone()
    }

    fn terminal_plist_path(&self) -> Option<PathBuf> {
        self.home
            .as_ref()
            .map(|h| h.join("Library/Preferences/com.apple.Terminal.plist"))
    }
}

impl ConfigFsPort for InMemoryConfigFs {
    fn home_dir(&self) -> Option<PathBuf> {
        self.home.clone()
    }

    fn xdg_config_home(&self) -> Option<PathBuf> {
        self.xdg.clone()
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
        let args_vec: Vec<String> = args.iter().map(|s| (*s).to_string()).collect();
        let mut guard = self.state.lock().expect("lock");
        guard
            .recorded_commands
            .push((program.to_string(), args_vec.clone()));

        if let Some(out) = guard
            .command_outputs
            .get(&(program.to_string(), args_vec.clone()))
        {
            return Ok(out.clone());
        }

        if program == "defaults" {
            let plist_path =
                self.terminal_plist_path()
                    .ok_or_else(|| TerminalSetupError::CommandFailed {
                        program: program.to_string(),
                        message: "missing HOME".to_string(),
                    })?;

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
                    if guard.fail_defaults_export {
                        return Err(TerminalSetupError::CommandFailed {
                            program: program.to_string(),
                            message: "simulated export failure".to_string(),
                        });
                    }
                    let bytes = guard
                        .live_export_bytes
                        .clone()
                        .or_else(|| guard.files.get(&plist_path).cloned())
                        .ok_or_else(|| TerminalSetupError::CommandFailed {
                            program: program.to_string(),
                            message: "domain does not exist".to_string(),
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

fn encode_binary_plist(value: &Value) -> Vec<u8> {
    let mut buf = Vec::new();
    plist::to_writer_binary(&mut buf, value).expect("encode binary1 plist");
    buf
}

fn decode_plist(bytes: &[u8]) -> Value {
    Value::from_reader(Cursor::new(bytes)).expect("decode plist")
}

fn make_host(fs: Arc<InMemoryConfigFs>) -> TerminalSetupHost {
    TerminalSetupHost::new(default_providers(), fs)
}

#[test]
fn test_apple_terminal_macos_lifecycle_and_running_guard() {
    let fs = Arc::new(InMemoryConfigFs::new("/Users/alice", None, OsFamily::MacOs));
    let mut basic_profile = Dictionary::new();
    basic_profile.insert(
        "Font".to_string(),
        Value::Data(vec![0xde, 0xad, 0xbe, 0xef]),
    );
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
    let original_bytes = encode_binary_plist(&Value::Dictionary(root));
    fs.seed_bytes(
        "/Users/alice/Library/Preferences/com.apple.Terminal.plist",
        &original_bytes,
    );

    let host = make_host(Arc::clone(&fs));
    let env = TerminalEnv::default().with_term_program("Apple_Terminal");

    fs.set_running("Terminal", true);
    let plan = host.plan("apple-terminal", &env).expect("plan");
    assert_eq!(plan.status_before, InstallStatus::NotConfigured);
    assert!(!plan.changes.is_empty());
    assert!(plan.warnings.iter().any(|w| w.contains("cfprefsd")));
    assert!(plan.warnings.iter().any(|w| w.contains("Basic")));
    assert!(plan
        .changes
        .iter()
        .any(|c| c.summary.contains("Basic") && !c.summary.contains("PlistBuddy")));

    let guard_err = host
        .apply("apple-terminal", &env)
        .expect_err("must block apply when Terminal.app is running");
    assert!(matches!(
        guard_err,
        TerminalSetupError::ProcessRunning { .. }
    ));

    fs.set_running("Terminal", false);
    let receipt = host.apply("apple-terminal", &env).expect("apply");
    assert!(receipt.applied);
    assert_eq!(receipt.status_after, InstallStatus::Configured);
    assert!(receipt.changed_paths.contains(&PathBuf::from(
        "/Users/alice/Library/Preferences/com.apple.Terminal.plist"
    )));
    assert!(fs.has_file("/Users/alice/Library/Preferences/com.apple.Terminal.plist.grein.bak"));
    assert_eq!(
        fs.read_bytes_file("/Users/alice/Library/Preferences/com.apple.Terminal.plist.grein.bak")
            .as_deref(),
        Some(original_bytes.as_slice())
    );

    let snippet = fs
        .read_file("/Users/alice/.config/grein/apple-terminal/grein.terminal")
        .expect("grein.terminal");
    assert!(!snippet.contains("useOptionAsMetaKey"));
    assert!(snippet.contains("$F700"));
    assert!(snippet.contains("\\033[1;2A"));
    assert!(snippet.contains("$F703"));
    assert!(snippet.contains("\\033[1;2C"));
    assert!(snippet.contains("^$F700"));
    assert!(snippet.contains("\\033[1;6A"));
    assert!(snippet.contains("^$F703"));
    assert!(snippet.contains("\\033[1;6C"));

    let patched_bytes = fs
        .read_bytes_file("/Users/alice/Library/Preferences/com.apple.Terminal.plist")
        .expect("plist bytes");
    assert!(patched_bytes.starts_with(b"bplist00"));
    let patched = decode_plist(&patched_bytes);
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
        "must preserve user's existing useOptionAsMetaKey=false for non-US layouts"
    );
    assert_eq!(
        basic.get("Font").and_then(Value::as_data),
        Some([0xde, 0xad, 0xbe, 0xef].as_slice())
    );
    let keymap = basic
        .get("keyMapBoundKeys")
        .and_then(Value::as_dictionary)
        .expect("keyMapBoundKeys");
    assert_eq!(
        keymap.get("$F700").and_then(Value::as_string),
        Some("\x1b[1;2A")
    );
    assert_eq!(
        keymap.get("$F701").and_then(Value::as_string),
        Some("\x1b[1;2B")
    );
    assert_eq!(
        keymap.get("$F702").and_then(Value::as_string),
        Some("\x1b[1;2D")
    );
    assert_eq!(
        keymap.get("$F703").and_then(Value::as_string),
        Some("\x1b[1;2C")
    );
    assert_eq!(
        keymap.get("^$F700").and_then(Value::as_string),
        Some("\x1b[1;6A")
    );
    assert_eq!(
        keymap.get("^$F701").and_then(Value::as_string),
        Some("\x1b[1;6B")
    );
    assert_eq!(
        keymap.get("^$F702").and_then(Value::as_string),
        Some("\x1b[1;6D")
    );
    assert_eq!(
        keymap.get("^$F703").and_then(Value::as_string),
        Some("\x1b[1;6C")
    );

    let cmds = fs.recorded_commands();
    assert!(cmds.iter().any(|(prog, _)| prog == "defaults"));
    assert!(!cmds.iter().any(|(prog, _)| prog.contains("PlistBuddy")));

    let second = host.apply("apple-terminal", &env).expect("second apply");
    assert!(!second.applied);
    assert!(second.changed_paths.is_empty());
    assert_eq!(second.status_after, InstallStatus::Configured);

    let revert = host.revert("apple-terminal", &env).expect("revert");
    assert!(revert.reverted);
    assert!(!fs.has_file("/Users/alice/.config/grein/apple-terminal/grein.terminal"));
    assert!(!fs.has_file("/Users/alice/Library/Preferences/com.apple.Terminal.plist.grein.bak"));
    assert_eq!(
        fs.read_bytes_file("/Users/alice/Library/Preferences/com.apple.Terminal.plist")
            .as_deref(),
        Some(original_bytes.as_slice())
    );
}

#[test]
fn test_apple_terminal_patches_both_default_and_startup_profiles_preserving_blobs() {
    let fs = Arc::new(InMemoryConfigFs::new("/Users/alice", None, OsFamily::MacOs));

    let font_pro = vec![0x62, 0x70, 0x6c, 0x69, 0x73, 0x74, 0x01, 0x02];
    let color_pro = vec![0xaa, 0xbb, 0xcc, 0xdd];
    let font_homebrew = vec![0x11, 0x22, 0x33, 0x44];

    let mut pro_keymap = Dictionary::new();
    pro_keymap.insert("$F704".to_string(), Value::String("custom-f1".to_string()));
    let mut pro = Dictionary::new();
    pro.insert("Font".to_string(), Value::Data(font_pro.clone()));
    pro.insert(
        "BackgroundColor".to_string(),
        Value::Data(color_pro.clone()),
    );
    pro.insert("CursorType".to_string(), Value::Integer(1.into()));
    pro.insert("keyMapBoundKeys".to_string(), Value::Dictionary(pro_keymap));
    pro.insert("useOptionAsMetaKey".to_string(), Value::Boolean(true));

    let mut homebrew = Dictionary::new();
    homebrew.insert("Font".to_string(), Value::Data(font_homebrew.clone()));

    let mut basic = Dictionary::new();
    basic.insert("CursorBlink".to_string(), Value::Boolean(true));

    let mut window_settings = Dictionary::new();
    window_settings.insert("Pro".to_string(), Value::Dictionary(pro));
    window_settings.insert("Homebrew".to_string(), Value::Dictionary(homebrew));
    window_settings.insert("Basic".to_string(), Value::Dictionary(basic));

    let mut root = Dictionary::new();
    root.insert(
        "Default Window Settings".to_string(),
        Value::String("Pro".to_string()),
    );
    root.insert(
        "Startup Window Settings".to_string(),
        Value::String("Homebrew".to_string()),
    );
    root.insert(
        "Window Settings".to_string(),
        Value::Dictionary(window_settings),
    );

    fs.seed_bytes(
        "/Users/alice/Library/Preferences/com.apple.Terminal.plist",
        &encode_binary_plist(&Value::Dictionary(root)),
    );

    let host = make_host(Arc::clone(&fs));
    let env = TerminalEnv::default().with_term_program("Apple_Terminal");

    let plan = host.plan("apple-terminal", &env).expect("plan");
    assert!(plan
        .warnings
        .iter()
        .any(|w| w.contains("Pro") && w.contains("Homebrew")));
    assert!(plan
        .changes
        .iter()
        .any(|c| c.summary.contains("Pro") && c.summary.contains("Homebrew")));

    let receipt = host.apply("apple-terminal", &env).expect("apply");
    assert!(receipt.applied);
    assert_eq!(receipt.status_after, InstallStatus::Configured);

    let plist_bytes = fs
        .read_bytes_file("/Users/alice/Library/Preferences/com.apple.Terminal.plist")
        .expect("plist bytes");
    let decoded = decode_plist(&plist_bytes);
    let ws = decoded
        .as_dictionary()
        .and_then(|d| d.get("Window Settings"))
        .and_then(Value::as_dictionary)
        .expect("Window Settings");

    for profile_name in ["Pro", "Homebrew"] {
        let profile = ws
            .get(profile_name)
            .and_then(Value::as_dictionary)
            .expect(profile_name);
        let keymap = profile
            .get("keyMapBoundKeys")
            .and_then(Value::as_dictionary)
            .expect("keymap");
        for (key, expected) in [
            ("$F700", "\x1b[1;2A"),
            ("$F701", "\x1b[1;2B"),
            ("$F702", "\x1b[1;2D"),
            ("$F703", "\x1b[1;2C"),
            ("^$F700", "\x1b[1;6A"),
            ("^$F701", "\x1b[1;6B"),
            ("^$F702", "\x1b[1;6D"),
            ("^$F703", "\x1b[1;6C"),
        ] {
            let val = keymap.get(key).and_then(Value::as_string).expect(key);
            assert_eq!(val, expected);
            assert_eq!(val.as_bytes()[0], 0x1b);
            assert!(!val.contains("\\033"));
            assert!(!val.contains('\''));
        }
    }

    let pro_after = ws.get("Pro").and_then(Value::as_dictionary).expect("Pro");
    assert_eq!(
        pro_after
            .get("useOptionAsMetaKey")
            .and_then(Value::as_boolean),
        Some(true)
    );
    assert_eq!(
        pro_after.get("Font").and_then(Value::as_data),
        Some(font_pro.as_slice())
    );
    assert_eq!(
        pro_after.get("BackgroundColor").and_then(Value::as_data),
        Some(color_pro.as_slice())
    );
    assert_eq!(
        pro_after
            .get("keyMapBoundKeys")
            .and_then(Value::as_dictionary)
            .and_then(|k| k.get("$F704"))
            .and_then(Value::as_string),
        Some("custom-f1")
    );

    let homebrew_after = ws
        .get("Homebrew")
        .and_then(Value::as_dictionary)
        .expect("Homebrew");
    assert_eq!(homebrew_after.get("useOptionAsMetaKey"), None);
    assert_eq!(
        homebrew_after.get("Font").and_then(Value::as_data),
        Some(font_homebrew.as_slice())
    );

    let basic_after = ws
        .get("Basic")
        .and_then(Value::as_dictionary)
        .expect("Basic");
    assert_eq!(
        basic_after.get("CursorBlink").and_then(Value::as_boolean),
        Some(true)
    );
    assert_eq!(basic_after.get("useOptionAsMetaKey"), None);
    let basic_keymap = basic_after
        .get("keyMapBoundKeys")
        .and_then(Value::as_dictionary)
        .expect("Basic keymap");
    assert_eq!(
        basic_keymap.get("$F700").and_then(Value::as_string),
        Some("\x1b[1;2A")
    );
}

#[test]
fn test_apple_terminal_rejects_bare_f700_escaped_strings_and_missing_plist() {
    let env = TerminalEnv::default().with_term_program("Apple_Terminal");

    // 1. Missing plist + failed defaults export must not report Configured
    let fs_missing = Arc::new(InMemoryConfigFs::new("/Users/alice", None, OsFamily::MacOs));
    fs_missing.set_fail_defaults_export(true);
    let host_missing = make_host(Arc::clone(&fs_missing));
    let statuses = host_missing.status(&env).expect("status");
    let apple = statuses
        .iter()
        .find(|e| e.kind == TerminalKind::AppleTerminal)
        .expect("apple");
    assert_eq!(apple.install_status, InstallStatus::NotConfigured);

    // Even if snippet exists, missing/failed plist must stay Partial, never Configured
    let fs_snippet_only = Arc::new(InMemoryConfigFs::new("/Users/alice", None, OsFamily::MacOs));
    fs_snippet_only.set_fail_defaults_export(true);
    let host_snippet = make_host(Arc::clone(&fs_snippet_only));
    let plan = host_snippet.plan("apple-terminal", &env).expect("plan");
    assert_eq!(plan.status_before, InstallStatus::NotConfigured);
    let receipt = host_snippet.apply("apple-terminal", &env).expect("apply");
    assert_eq!(receipt.status_after, InstallStatus::Configured);

    // Now simulate failed defaults export AND remove plist file -> Partial
    fs_snippet_only.set_fail_defaults_export(true);
    fs_snippet_only
        .remove_file(Path::new(
            "/Users/alice/Library/Preferences/com.apple.Terminal.plist",
        ))
        .expect("remove");
    let partial_status = host_snippet
        .status(&env)
        .expect("status")
        .into_iter()
        .find(|e| e.kind == TerminalKind::AppleTerminal)
        .expect("apple");
    assert_eq!(partial_status.install_status, InstallStatus::Partial);

    // 2. Bare F700 (missing `$`) in binary plist must NOT be Configured
    let fs_bare = Arc::new(InMemoryConfigFs::new("/Users/alice", None, OsFamily::MacOs));
    let mut bare_keymap = Dictionary::new();
    bare_keymap.insert("F700".to_string(), Value::String("\x1b[1;2A".to_string()));
    bare_keymap.insert("F701".to_string(), Value::String("\x1b[1;2B".to_string()));
    bare_keymap.insert("F702".to_string(), Value::String("\x1b[1;2D".to_string()));
    bare_keymap.insert("F703".to_string(), Value::String("\x1b[1;2C".to_string()));
    let mut basic = Dictionary::new();
    basic.insert("useOptionAsMetaKey".to_string(), Value::Boolean(true));
    basic.insert(
        "keyMapBoundKeys".to_string(),
        Value::Dictionary(bare_keymap),
    );
    let mut ws = Dictionary::new();
    ws.insert("Basic".to_string(), Value::Dictionary(basic));
    let mut root = Dictionary::new();
    root.insert("Window Settings".to_string(), Value::Dictionary(ws));
    fs_bare.seed_bytes(
        "/Users/alice/Library/Preferences/com.apple.Terminal.plist",
        &encode_binary_plist(&Value::Dictionary(root)),
    );
    let host_bare = make_host(Arc::clone(&fs_bare));
    let bare_status = host_bare
        .status(&env)
        .expect("status")
        .into_iter()
        .find(|e| e.kind == TerminalKind::AppleTerminal)
        .expect("apple");
    assert_eq!(bare_status.install_status, InstallStatus::NotConfigured);

    // 3. Literal `\\033[1;2A` in binary plist (old broken format) must NOT be Configured
    let fs_escaped = Arc::new(InMemoryConfigFs::new("/Users/alice", None, OsFamily::MacOs));
    let mut esc_keymap = Dictionary::new();
    esc_keymap.insert("$F700".to_string(), Value::String("\\033[1;2A".to_string()));
    esc_keymap.insert("$F701".to_string(), Value::String("\\033[1;2B".to_string()));
    esc_keymap.insert("$F702".to_string(), Value::String("\\033[1;2D".to_string()));
    esc_keymap.insert("$F703".to_string(), Value::String("\\033[1;2C".to_string()));
    let mut basic_esc = Dictionary::new();
    basic_esc.insert("useOptionAsMetaKey".to_string(), Value::Boolean(true));
    basic_esc.insert("keyMapBoundKeys".to_string(), Value::Dictionary(esc_keymap));
    let mut ws_esc = Dictionary::new();
    ws_esc.insert("Basic".to_string(), Value::Dictionary(basic_esc));
    let mut root_esc = Dictionary::new();
    root_esc.insert("Window Settings".to_string(), Value::Dictionary(ws_esc));
    fs_escaped.seed_bytes(
        "/Users/alice/Library/Preferences/com.apple.Terminal.plist",
        &encode_binary_plist(&Value::Dictionary(root_esc)),
    );
    let host_esc = make_host(Arc::clone(&fs_escaped));
    let esc_status = host_esc
        .status(&env)
        .expect("status")
        .into_iter()
        .find(|e| e.kind == TerminalKind::AppleTerminal)
        .expect("apple");
    assert_eq!(esc_status.install_status, InstallStatus::NotConfigured);
}

#[test]
fn test_apple_terminal_revert_without_backup_surgically_removes_grein_keys() {
    let fs = Arc::new(InMemoryConfigFs::new("/Users/alice", None, OsFamily::MacOs));

    let mut keymap = Dictionary::new();
    keymap.insert("$F700".to_string(), Value::String("\x1b[1;2A".to_string()));
    keymap.insert("$F701".to_string(), Value::String("\x1b[1;2B".to_string()));
    keymap.insert("$F702".to_string(), Value::String("\x1b[1;2D".to_string()));
    keymap.insert("$F703".to_string(), Value::String("\x1b[1;2C".to_string()));
    keymap.insert("^$F700".to_string(), Value::String("\x1b[1;6A".to_string()));
    keymap.insert("^$F701".to_string(), Value::String("\x1b[1;6B".to_string()));
    keymap.insert("^$F702".to_string(), Value::String("\x1b[1;6D".to_string()));
    keymap.insert("^$F703".to_string(), Value::String("\x1b[1;6C".to_string()));
    keymap.insert("~$F700".to_string(), Value::String("\x1b[1;4A".to_string()));
    keymap.insert("$F704".to_string(), Value::String("keep-me".to_string()));

    let mut pro = Dictionary::new();
    pro.insert("Font".to_string(), Value::Data(vec![1, 2, 3, 4]));
    pro.insert("useOptionAsMetaKey".to_string(), Value::Boolean(true));
    pro.insert("keyMapBoundKeys".to_string(), Value::Dictionary(keymap));

    let mut ws = Dictionary::new();
    ws.insert("Pro".to_string(), Value::Dictionary(pro));
    let mut root = Dictionary::new();
    root.insert(
        "Default Window Settings".to_string(),
        Value::String("Pro".to_string()),
    );
    root.insert("Window Settings".to_string(), Value::Dictionary(ws));

    fs.seed_bytes(
        "/Users/alice/Library/Preferences/com.apple.Terminal.plist",
        &encode_binary_plist(&Value::Dictionary(root)),
    );

    let host = make_host(Arc::clone(&fs));
    let env = TerminalEnv::default().with_term_program("Apple_Terminal");

    let revert = host.revert("apple-terminal", &env).expect("revert");
    assert!(revert.reverted);
    assert!(revert.restored_paths.contains(&PathBuf::from(
        "/Users/alice/Library/Preferences/com.apple.Terminal.plist"
    )));

    let after_bytes = fs
        .read_bytes_file("/Users/alice/Library/Preferences/com.apple.Terminal.plist")
        .expect("plist after revert");
    assert!(after_bytes.starts_with(b"bplist00"));
    let decoded = decode_plist(&after_bytes);
    let pro_after = decoded
        .as_dictionary()
        .and_then(|d| d.get("Window Settings"))
        .and_then(Value::as_dictionary)
        .and_then(|ws| ws.get("Pro"))
        .and_then(Value::as_dictionary)
        .expect("Pro");
    assert_eq!(
        pro_after.get("Font").and_then(Value::as_data),
        Some([1, 2, 3, 4].as_slice())
    );
    let keymap_after = pro_after
        .get("keyMapBoundKeys")
        .and_then(Value::as_dictionary)
        .expect("keymap");
    assert!(keymap_after.get("$F700").is_none());
    assert!(keymap_after.get("$F701").is_none());
    assert!(keymap_after.get("$F702").is_none());
    assert!(keymap_after.get("$F703").is_none());
    assert!(keymap_after.get("^$F700").is_none());
    assert!(keymap_after.get("^$F701").is_none());
    assert!(keymap_after.get("^$F702").is_none());
    assert!(keymap_after.get("^$F703").is_none());
    assert!(keymap_after.get("~$F700").is_none());
    assert_eq!(
        keymap_after.get("$F704").and_then(Value::as_string),
        Some("keep-me")
    );
}

#[test]
fn test_apple_terminal_multi_profile_partial_detection_and_patching() {
    let fs = Arc::new(InMemoryConfigFs::new("/Users/alice", None, OsFamily::MacOs));
    let env = TerminalEnv::default().with_term_program("Apple_Terminal");

    let mut basic_keymap = Dictionary::new();
    basic_keymap.insert("$F700".to_string(), Value::String("\x1b[1;2A".to_string()));
    basic_keymap.insert("$F701".to_string(), Value::String("\x1b[1;2B".to_string()));
    basic_keymap.insert("$F702".to_string(), Value::String("\x1b[1;2D".to_string()));
    basic_keymap.insert("$F703".to_string(), Value::String("\x1b[1;2C".to_string()));
    basic_keymap.insert("^$F700".to_string(), Value::String("\x1b[1;6A".to_string()));
    basic_keymap.insert("^$F701".to_string(), Value::String("\x1b[1;6B".to_string()));
    basic_keymap.insert("^$F702".to_string(), Value::String("\x1b[1;6D".to_string()));
    basic_keymap.insert("^$F703".to_string(), Value::String("\x1b[1;6C".to_string()));
    let mut basic = Dictionary::new();
    basic.insert(
        "keyMapBoundKeys".to_string(),
        Value::Dictionary(basic_keymap),
    );

    let mut pro = Dictionary::new();
    pro.insert("Font".to_string(), Value::Data(vec![0x01, 0x02]));

    let mut ws = Dictionary::new();
    ws.insert("Basic".to_string(), Value::Dictionary(basic));
    ws.insert("Pro".to_string(), Value::Dictionary(pro));

    let mut root = Dictionary::new();
    root.insert(
        "Default Window Settings".to_string(),
        Value::String("Basic".to_string()),
    );
    root.insert(
        "Startup Window Settings".to_string(),
        Value::String("Basic".to_string()),
    );
    root.insert("Window Settings".to_string(), Value::Dictionary(ws));

    fs.seed_bytes(
        "/Users/alice/Library/Preferences/com.apple.Terminal.plist",
        &encode_binary_plist(&Value::Dictionary(root)),
    );

    let host = make_host(Arc::clone(&fs));
    let status_before = host
        .status(&env)
        .expect("status")
        .into_iter()
        .find(|e| e.kind == TerminalKind::AppleTerminal)
        .expect("apple");
    assert_eq!(status_before.install_status, InstallStatus::Partial);
    assert!(
        status_before.notes.iter().any(|n| n.contains("Pro")),
        "status notes should surface unconfigured profile `Pro`, got: {:?}",
        status_before.notes
    );

    let plan = host.plan("apple-terminal", &env).expect("plan");
    assert_eq!(plan.status_before, InstallStatus::Partial);
    assert!(plan.changes.iter().any(|c| c.summary.contains("Pro")));

    let receipt = host.apply("apple-terminal", &env).expect("apply");
    assert!(receipt.applied);
    assert_eq!(receipt.status_after, InstallStatus::Configured);

    let decoded = decode_plist(
        &fs.read_bytes_file("/Users/alice/Library/Preferences/com.apple.Terminal.plist")
            .expect("plist"),
    );
    let pro_after = decoded
        .as_dictionary()
        .and_then(|d| d.get("Window Settings"))
        .and_then(Value::as_dictionary)
        .and_then(|w| w.get("Pro"))
        .and_then(Value::as_dictionary)
        .expect("Pro");
    assert_eq!(
        pro_after.get("Font").and_then(Value::as_data),
        Some([0x01, 0x02].as_slice())
    );
    assert_eq!(pro_after.get("useOptionAsMetaKey"), None);
    let pro_keymap = pro_after
        .get("keyMapBoundKeys")
        .and_then(Value::as_dictionary)
        .expect("Pro keymap");
    assert_eq!(
        pro_keymap.get("$F700").and_then(Value::as_string),
        Some("\x1b[1;2A")
    );
    assert_eq!(
        pro_keymap.get("$F703").and_then(Value::as_string),
        Some("\x1b[1;2C")
    );
    assert_eq!(
        pro_keymap.get("^$F700").and_then(Value::as_string),
        Some("\x1b[1;6A")
    );
    assert_eq!(
        pro_keymap.get("^$F703").and_then(Value::as_string),
        Some("\x1b[1;6C")
    );

    let second = host.apply("apple-terminal", &env).expect("second apply");
    assert!(!second.applied);
    assert_eq!(second.status_after, InstallStatus::Configured);

    // Adding a new unconfigured profile when snippet + Basic/Pro are already Configured must flip to Partial
    let mut current_plist = decode_plist(
        &fs.read_bytes_file("/Users/alice/Library/Preferences/com.apple.Terminal.plist")
            .expect("plist"),
    );
    let mut custom = Dictionary::new();
    custom.insert("Font".to_string(), Value::Data(vec![0x03, 0x04]));
    current_plist
        .as_dictionary_mut()
        .and_then(|d| d.get_mut("Window Settings"))
        .and_then(Value::as_dictionary_mut)
        .expect("Window Settings")
        .insert("Homebrew".to_string(), Value::Dictionary(custom));
    fs.seed_bytes(
        "/Users/alice/Library/Preferences/com.apple.Terminal.plist",
        &encode_binary_plist(&current_plist),
    );

    let after_add = host
        .status(&env)
        .expect("status")
        .into_iter()
        .find(|e| e.kind == TerminalKind::AppleTerminal)
        .expect("apple");
    assert_eq!(after_add.install_status, InstallStatus::Partial);
    assert!(
        after_add.notes.iter().any(|n| n.contains("Homebrew")),
        "status notes should surface unconfigured profile `Homebrew`, got: {:?}",
        after_add.notes
    );

    let third = host.apply("apple-terminal", &env).expect("third apply");
    assert!(third.applied);
    assert_eq!(third.status_after, InstallStatus::Configured);
}

#[test]
fn test_apple_terminal_cleans_stale_bare_grein_keys_and_preserves_custom_bare_keys() {
    let fs = Arc::new(InMemoryConfigFs::new("/Users/alice", None, OsFamily::MacOs));
    let env = TerminalEnv::default().with_term_program("Apple_Terminal");

    let mut basic_keymap = Dictionary::new();
    basic_keymap.insert("$F700".to_string(), Value::String("\x1b[1;2A".to_string()));
    basic_keymap.insert("$F701".to_string(), Value::String("\x1b[1;2B".to_string()));
    basic_keymap.insert("$F702".to_string(), Value::String("\x1b[1;2D".to_string()));
    basic_keymap.insert("$F703".to_string(), Value::String("\x1b[1;2C".to_string()));
    basic_keymap.insert("^$F700".to_string(), Value::String("\x1b[1;6A".to_string()));
    basic_keymap.insert("^$F701".to_string(), Value::String("\x1b[1;6B".to_string()));
    basic_keymap.insert("^$F702".to_string(), Value::String("\x1b[1;6D".to_string()));
    basic_keymap.insert("^$F703".to_string(), Value::String("\x1b[1;6C".to_string()));
    basic_keymap.insert("~$F700".to_string(), Value::String("\x1b[1;4A".to_string()));
    basic_keymap.insert("~$F701".to_string(), Value::String("\x1b[1;4B".to_string()));
    basic_keymap.insert("~$F702".to_string(), Value::String("\x1b[1;4D".to_string()));
    basic_keymap.insert("~$F703".to_string(), Value::String("\x1b[1;4C".to_string()));
    basic_keymap.insert("F700".to_string(), Value::String("\\033[1;2A".to_string()));
    basic_keymap.insert("F701".to_string(), Value::String("\\033[1;2B".to_string()));
    basic_keymap.insert("F702".to_string(), Value::String("\\033[1;2D".to_string()));
    basic_keymap.insert("F703".to_string(), Value::String("\\033[1;2C".to_string()));
    let mut basic = Dictionary::new();
    basic.insert(
        "keyMapBoundKeys".to_string(),
        Value::Dictionary(basic_keymap),
    );

    let mut pro_keymap = Dictionary::new();
    pro_keymap.insert("F700".to_string(), Value::String("\x1b[A".to_string()));
    pro_keymap.insert("F701".to_string(), Value::String("custom-down".to_string()));
    pro_keymap.insert(
        "~$F700".to_string(),
        Value::String("custom-opt-shift-up".to_string()),
    );
    let mut pro = Dictionary::new();
    pro.insert("Font".to_string(), Value::Data(vec![9, 8]));
    pro.insert("keyMapBoundKeys".to_string(), Value::Dictionary(pro_keymap));

    let mut ws = Dictionary::new();
    ws.insert("Basic".to_string(), Value::Dictionary(basic));
    ws.insert("Pro".to_string(), Value::Dictionary(pro));

    let mut root = Dictionary::new();
    root.insert(
        "Default Window Settings".to_string(),
        Value::String("Basic".to_string()),
    );
    root.insert("Window Settings".to_string(), Value::Dictionary(ws));

    fs.seed_bytes(
        "/Users/alice/Library/Preferences/com.apple.Terminal.plist",
        &encode_binary_plist(&Value::Dictionary(root)),
    );

    let host = make_host(Arc::clone(&fs));
    let status_before = host
        .status(&env)
        .expect("status")
        .into_iter()
        .find(|e| e.kind == TerminalKind::AppleTerminal)
        .expect("apple");
    assert_eq!(status_before.install_status, InstallStatus::Partial);

    let receipt = host.apply("apple-terminal", &env).expect("apply");
    assert!(receipt.applied);
    assert_eq!(receipt.status_after, InstallStatus::Configured);

    let decoded = decode_plist(
        &fs.read_bytes_file("/Users/alice/Library/Preferences/com.apple.Terminal.plist")
            .expect("plist"),
    );
    let ws_after = decoded
        .as_dictionary()
        .and_then(|d| d.get("Window Settings"))
        .and_then(Value::as_dictionary)
        .expect("Window Settings");

    let basic_km_after = ws_after
        .get("Basic")
        .and_then(Value::as_dictionary)
        .and_then(|p| p.get("keyMapBoundKeys"))
        .and_then(Value::as_dictionary)
        .expect("Basic keymap");
    for bare in ["F700", "F701", "F702", "F703"] {
        assert!(
            basic_km_after.get(bare).is_none(),
            "stale legacy {bare} must be removed"
        );
    }
    for legacy in ["~$F700", "~$F701", "~$F702", "~$F703"] {
        assert!(
            basic_km_after.get(legacy).is_none(),
            "stale legacy {legacy} must be removed"
        );
    }
    assert_eq!(
        basic_km_after.get("$F700").and_then(Value::as_string),
        Some("\x1b[1;2A")
    );
    assert_eq!(
        basic_km_after.get("^$F700").and_then(Value::as_string),
        Some("\x1b[1;6A")
    );

    let pro_after = ws_after
        .get("Pro")
        .and_then(Value::as_dictionary)
        .expect("Pro");
    assert_eq!(
        pro_after.get("Font").and_then(Value::as_data),
        Some([9, 8].as_slice())
    );
    let pro_km_after = pro_after
        .get("keyMapBoundKeys")
        .and_then(Value::as_dictionary)
        .expect("Pro keymap");
    assert_eq!(
        pro_km_after.get("F700").and_then(Value::as_string),
        Some("\x1b[A")
    );
    assert_eq!(
        pro_km_after.get("F701").and_then(Value::as_string),
        Some("custom-down")
    );
    assert_eq!(
        pro_km_after.get("~$F700").and_then(Value::as_string),
        Some("custom-opt-shift-up")
    );
    assert_eq!(
        pro_km_after.get("^$F700").and_then(Value::as_string),
        Some("\x1b[1;6A")
    );
    assert_eq!(
        pro_km_after.get("$F700").and_then(Value::as_string),
        Some("\x1b[1;2A")
    );

    let second = host.apply("apple-terminal", &env).expect("second apply");
    assert!(!second.applied);
    assert_eq!(second.status_after, InstallStatus::Configured);

    // Even when snippet and $F700..$F703 are configured, a stale bare F700="\\033[1;2A" forces Partial and gets cleaned up on apply
    let mut reinjected = decode_plist(
        &fs.read_bytes_file("/Users/alice/Library/Preferences/com.apple.Terminal.plist")
            .expect("plist"),
    );
    reinjected
        .as_dictionary_mut()
        .and_then(|d| d.get_mut("Window Settings"))
        .and_then(Value::as_dictionary_mut)
        .and_then(|ws| ws.get_mut("Basic"))
        .and_then(Value::as_dictionary_mut)
        .and_then(|b| b.get_mut("keyMapBoundKeys"))
        .and_then(Value::as_dictionary_mut)
        .expect("Basic keymap")
        .insert("F700".to_string(), Value::String("\\033[1;2A".to_string()));
    fs.seed_bytes(
        "/Users/alice/Library/Preferences/com.apple.Terminal.plist",
        &encode_binary_plist(&reinjected),
    );
    let stale_status = host
        .status(&env)
        .expect("status")
        .into_iter()
        .find(|e| e.kind == TerminalKind::AppleTerminal)
        .expect("apple");
    assert_eq!(stale_status.install_status, InstallStatus::Partial);

    let cleaned = host.apply("apple-terminal", &env).expect("clean apply");
    assert!(cleaned.applied);
    assert_eq!(cleaned.status_after, InstallStatus::Configured);
    let cleaned_plist = decode_plist(
        &fs.read_bytes_file("/Users/alice/Library/Preferences/com.apple.Terminal.plist")
            .expect("plist"),
    );
    assert!(cleaned_plist
        .as_dictionary()
        .and_then(|d| d.get("Window Settings"))
        .and_then(Value::as_dictionary)
        .and_then(|ws| ws.get("Basic"))
        .and_then(Value::as_dictionary)
        .and_then(|b| b.get("keyMapBoundKeys"))
        .and_then(Value::as_dictionary)
        .and_then(|km| km.get("F700"))
        .is_none());
}

#[test]
fn test_host_trims_grein_terminal_override() {
    let fs = Arc::new(InMemoryConfigFs::new("/Users/alice", None, OsFamily::MacOs));
    let host = make_host(fs);
    let env = TerminalEnv {
        grein_terminal_override: Some("  apple-terminal \n".to_string()),
        ..TerminalEnv::default()
    };
    assert_eq!(host.active_terminal(&env), TerminalKind::AppleTerminal);
}

#[test]
fn test_real_config_fs_atomic_bytes_and_process_check() {
    use grein_cli::terminal::fs::RealConfigFs;

    let temp = tempfile::tempdir().expect("tempdir");
    let fs = RealConfigFs::new();

    let nested = temp.path().join("nested/dir/sample.plist");
    assert_eq!(fs.read_bytes(&nested).expect("read missing"), None);

    let payload = b"bplist00\x00\x01\x1b[1;2A\xff";
    fs.write_bytes_atomic(&nested, payload)
        .expect("write_bytes_atomic");
    assert_eq!(
        fs.read_bytes(&nested).expect("read written").as_deref(),
        Some(payload.as_slice())
    );

    let copied = temp.path().join("backup/sample.plist.bak");
    fs.copy_file(&nested, &copied).expect("copy_file");
    assert_eq!(
        fs.read_bytes(&copied).expect("read copied").as_deref(),
        Some(payload.as_slice())
    );

    assert!(!fs.is_process_running("grein-definitely-not-running-xyz-999"));
}

#[test]
fn test_macos_only_installers_report_not_applicable_on_linux() {
    let fs = Arc::new(InMemoryConfigFs::new("/home/alice", None, OsFamily::Linux));
    let host = make_host(fs);
    let env = TerminalEnv::default();

    let statuses = host.status(&env).expect("status");
    let apple = statuses
        .iter()
        .find(|e| e.kind == TerminalKind::AppleTerminal)
        .expect("apple entry");
    let iterm = statuses
        .iter()
        .find(|e| e.kind == TerminalKind::ITerm2)
        .expect("iterm entry");
    assert_eq!(apple.install_status, InstallStatus::NotApplicable);
    assert_eq!(iterm.install_status, InstallStatus::NotApplicable);

    let receipt = host.apply("iterm2", &env).expect("apply on linux");
    assert!(!receipt.applied);
    assert_eq!(receipt.status_after, InstallStatus::NotApplicable);
}

#[test]
fn test_iterm2_macos_lifecycle_idempotency_and_revert() {
    let fs = Arc::new(InMemoryConfigFs::new("/Users/alice", None, OsFamily::MacOs));
    let host = make_host(Arc::clone(&fs));
    let env = TerminalEnv::default().with_term_program("iTerm.app");

    let plan = host.plan("auto", &env).expect("plan");
    assert_eq!(plan.terminal, TerminalKind::ITerm2);
    assert_eq!(plan.status_before, InstallStatus::NotConfigured);
    assert_eq!(plan.changes.len(), 1);

    let receipt = host.apply("iterm2", &env).expect("apply");
    assert!(receipt.applied);
    assert_eq!(receipt.status_after, InstallStatus::Configured);
    let json_text = fs
        .read_file("/Users/alice/Library/Application Support/iTerm2/DynamicProfiles/grein.json")
        .expect("grein.json");
    let parsed: serde_json::Value = serde_json::from_str(&json_text).expect("valid json");
    assert_eq!(
        parsed["Profiles"][0]["Dynamic Profile Parent Name"],
        "Default"
    );
    assert_eq!(parsed["Profiles"][0]["Option Key Sends"], 2);
    assert_eq!(
        parsed["Profiles"][0]["Keyboard Map"]["0xf700-0x220000"]["Text"],
        "[1;2A"
    );
    assert_eq!(
        parsed["Profiles"][0]["Keyboard Map"]["0xd-0x20000"]["Text"],
        "[13;2u"
    );

    let second = host.apply("iterm2", &env).expect("second apply");
    assert!(!second.applied);
    assert_eq!(second.status_after, InstallStatus::Configured);

    let revert = host.revert("iterm2", &env).expect("revert");
    assert!(revert.reverted);
    assert!(
        !fs.has_file("/Users/alice/Library/Application Support/iTerm2/DynamicProfiles/grein.json")
    );
}

#[test]
fn test_ghostty_macos_vs_xdg_precedence_backup_idempotency_and_revert() {
    // macOS default prefers Application Support/com.mitchellh.ghostty
    let mac_fs = Arc::new(InMemoryConfigFs::new("/Users/alice", None, OsFamily::MacOs));
    mac_fs.seed_file(
        "/Users/alice/Library/Application Support/com.mitchellh.ghostty/config",
        "font-size = 14\n",
    );
    let mac_host = make_host(Arc::clone(&mac_fs));
    let env = TerminalEnv::default().with_term_program("ghostty");

    let receipt = mac_host.apply("auto", &env).expect("mac apply");
    assert!(receipt.applied);
    assert_eq!(receipt.terminal, TerminalKind::Ghostty);
    assert!(mac_fs
        .has_file("/Users/alice/Library/Application Support/com.mitchellh.ghostty/grein.conf"));
    assert!(mac_fs.has_file(
        "/Users/alice/Library/Application Support/com.mitchellh.ghostty/config.grein.bak"
    ));

    let grein_conf = mac_fs
        .read_file("/Users/alice/Library/Application Support/com.mitchellh.ghostty/grein.conf")
        .expect("grein.conf");
    assert!(!grein_conf.contains("macos-option-as-alt"));
    for dir in ["up", "down", "left", "right"] {
        assert!(
            grein_conf.contains(&format!("keybind = shift+{dir}=unbind")),
            "missing shift+{dir}=unbind in {grein_conf:?}"
        );
    }

    let updated = mac_fs
        .read_file("/Users/alice/Library/Application Support/com.mitchellh.ghostty/config")
        .expect("config");
    assert!(updated.contains("font-size = 14"));
    assert!(updated.contains("config-file = ?grein.conf"));

    // Idempotent second run
    let second = mac_host.apply("ghostty", &env).expect("second");
    assert!(!second.applied);
    assert_eq!(second.status_after, InstallStatus::Configured);

    // Revert restores backup and removes grein.conf
    let revert = mac_host.revert("ghostty", &env).expect("revert");
    assert!(revert.reverted);
    assert_eq!(
        mac_fs
            .read_file("/Users/alice/Library/Application Support/com.mitchellh.ghostty/config")
            .as_deref(),
        Some("font-size = 14\n")
    );
    assert!(!mac_fs
        .has_file("/Users/alice/Library/Application Support/com.mitchellh.ghostty/grein.conf"));

    // macOS falls back to XDG if XDG config exists and Application Support config does not
    let mac_xdg_fs = Arc::new(InMemoryConfigFs::new("/Users/alice", None, OsFamily::MacOs));
    mac_xdg_fs.seed_file("/Users/alice/.config/ghostty/config", "theme = nord\n");
    let mac_xdg_host = make_host(Arc::clone(&mac_xdg_fs));
    let plan = mac_xdg_host.plan("ghostty", &env).expect("plan");
    assert!(plan
        .changes
        .iter()
        .any(|c| c.path == Path::new("/Users/alice/.config/ghostty/grein.conf")));

    // Linux uses XDG_CONFIG_HOME
    let linux_fs = Arc::new(InMemoryConfigFs::new(
        "/home/alice",
        Some("/home/alice/.xdg"),
        OsFamily::Linux,
    ));
    let linux_host = make_host(Arc::clone(&linux_fs));
    linux_host.apply("ghostty", &env).expect("linux apply");
    assert!(linux_fs.has_file("/home/alice/.xdg/ghostty/grein.conf"));
    assert!(linux_fs.has_file("/home/alice/.xdg/ghostty/config"));

    // Older grein.conf setting `macos-option-as-alt = true` is detected as Partial and cleaned up on re-apply
    let stale_fs = Arc::new(InMemoryConfigFs::new("/Users/alice", None, OsFamily::MacOs));
    stale_fs.seed_file(
        "/Users/alice/Library/Application Support/com.mitchellh.ghostty/config",
        "config-file = ?grein.conf\n",
    );
    stale_fs.seed_file(
        "/Users/alice/Library/Application Support/com.mitchellh.ghostty/grein.conf",
        "macos-option-as-alt = true\nkeybind = shift+up=unbind\nkeybind = shift+down=unbind\nkeybind = shift+left=unbind\nkeybind = shift+right=unbind\n",
    );
    let stale_host = make_host(Arc::clone(&stale_fs));
    let stale_plan = stale_host.plan("ghostty", &env).expect("stale plan");
    assert_eq!(stale_plan.status_before, InstallStatus::Partial);
    assert!(stale_plan.changes.iter().any(|c| c.path
        == Path::new("/Users/alice/Library/Application Support/com.mitchellh.ghostty/grein.conf")));
    let reapplied = stale_host.apply("ghostty", &env).expect("reapply");
    assert!(reapplied.applied);
    assert_eq!(reapplied.status_after, InstallStatus::Configured);
    let refreshed_conf = stale_fs
        .read_file("/Users/alice/Library/Application Support/com.mitchellh.ghostty/grein.conf")
        .expect("refreshed grein.conf");
    assert!(!refreshed_conf.contains("macos-option-as-alt"));
    for dir in ["up", "down", "left", "right"] {
        assert!(refreshed_conf.contains(&format!("keybind = shift+{dir}=unbind")));
    }
}

#[test]
fn test_kitty_lifecycle_backup_idempotency_and_revert() {
    let fs = Arc::new(InMemoryConfigFs::new("/home/alice", None, OsFamily::Linux));
    fs.seed_file("/home/alice/.config/kitty/kitty.conf", "font_size 13.0\n");
    let host = make_host(Arc::clone(&fs));
    let env = TerminalEnv::default().with_kitty_window_id("1");

    let plan = host.plan("auto", &env).expect("plan");
    assert_eq!(plan.terminal, TerminalKind::Kitty);
    assert_eq!(plan.status_before, InstallStatus::NotConfigured);
    assert_eq!(plan.changes.len(), 2);

    let receipt = host.apply("kitty", &env).expect("apply");
    assert!(receipt.applied);
    assert_eq!(receipt.status_after, InstallStatus::Configured);
    assert_eq!(
        fs.read_file("/home/alice/.config/kitty/grein.conf")
            .as_deref(),
        Some("macos_option_as_alt yes\n")
    );
    let kitty_conf = fs
        .read_file("/home/alice/.config/kitty/kitty.conf")
        .expect("kitty.conf");
    assert!(kitty_conf.contains("font_size 13.0"));
    assert!(kitty_conf.contains("include grein.conf"));
    assert!(fs.has_file("/home/alice/.config/kitty/kitty.conf.grein.bak"));

    let second = host.apply("kitty", &env).expect("second");
    assert!(!second.applied);
    assert_eq!(second.status_after, InstallStatus::Configured);

    let revert = host.revert("kitty", &env).expect("revert");
    assert!(revert.reverted);
    assert_eq!(
        fs.read_file("/home/alice/.config/kitty/kitty.conf")
            .as_deref(),
        Some("font_size 13.0\n")
    );
    assert!(!fs.has_file("/home/alice/.config/kitty/grein.conf"));
}

#[test]
fn test_wezterm_inserts_before_return_and_reverts() {
    let fs = Arc::new(InMemoryConfigFs::new("/home/alice", None, OsFamily::Linux));
    fs.seed_file(
        "/home/alice/.wezterm.lua",
        "local wezterm = require('wezterm')\nlocal config = {}\nreturn config\n",
    );
    let host = make_host(Arc::clone(&fs));
    let env = TerminalEnv::default().with_term_program("WezTerm");

    let receipt = host.apply("auto", &env).expect("apply");
    assert!(receipt.applied);
    assert_eq!(receipt.terminal, TerminalKind::WezTerm);
    assert_eq!(receipt.status_after, InstallStatus::Configured);

    let grein_lua = fs
        .read_file("/home/alice/.config/wezterm/grein.lua")
        .expect("grein.lua");
    assert!(grein_lua.contains("enable_kitty_keyboard = true"));

    let wezterm_lua = fs
        .read_file("/home/alice/.wezterm.lua")
        .expect(".wezterm.lua");
    let block_pos = wezterm_lua
        .find("-- BEGIN GREIN TERMINAL CONFIG")
        .expect("begin marker");
    let return_pos = wezterm_lua.find("return config").expect("return config");
    assert!(
        block_pos < return_pos,
        "loader block must precede return config"
    );

    let second = host.apply("wezterm", &env).expect("second");
    assert!(!second.applied);
    assert_eq!(second.status_after, InstallStatus::Configured);

    let revert = host.revert("wezterm", &env).expect("revert");
    assert!(revert.reverted);
    assert_eq!(
        fs.read_file("/home/alice/.wezterm.lua").as_deref(),
        Some("local wezterm = require('wezterm')\nlocal config = {}\nreturn config\n")
    );
    assert!(!fs.has_file("/home/alice/.config/wezterm/grein.lua"));
}

#[test]
fn test_alacritty_updates_existing_general_import_and_reverts() {
    let fs = Arc::new(InMemoryConfigFs::new("/home/alice", None, OsFamily::Linux));
    fs.seed_file(
        "/home/alice/.config/alacritty/alacritty.toml",
        "[general]\nimport = [\"~/.config/alacritty/theme.toml\"]\n\n[font]\nsize = 12\n",
    );
    let host = make_host(Arc::clone(&fs));
    let env = TerminalEnv::default().with_term_program("Alacritty");

    let receipt = host.apply("alacritty", &env).expect("apply");
    assert!(receipt.applied);
    assert_eq!(receipt.status_after, InstallStatus::Configured);
    assert_eq!(
        fs.read_file("/home/alice/.config/alacritty/grein.toml")
            .as_deref(),
        Some("[window]\noption_as_alt = \"Both\"\n")
    );
    let main_toml = fs
        .read_file("/home/alice/.config/alacritty/alacritty.toml")
        .expect("alacritty.toml");
    assert!(main_toml.contains("theme.toml"));
    assert!(main_toml.contains("/home/alice/.config/alacritty/grein.toml"));

    let second = host.apply("alacritty", &env).expect("second");
    assert!(!second.applied);
    assert_eq!(second.status_after, InstallStatus::Configured);

    let revert = host.revert("alacritty", &env).expect("revert");
    assert!(revert.reverted);
    assert_eq!(
        fs.read_file("/home/alice/.config/alacritty/alacritty.toml")
            .as_deref(),
        Some("[general]\nimport = [\"~/.config/alacritty/theme.toml\"]\n\n[font]\nsize = 12\n")
    );
    assert!(!fs.has_file("/home/alice/.config/alacritty/grein.toml"));
}

#[test]
fn test_tmux_precedence_idempotency_and_revert() {
    let fs = Arc::new(InMemoryConfigFs::new("/home/alice", None, OsFamily::Linux));
    fs.seed_file("/home/alice/.tmux.conf", "set -g mouse on\n");
    let host = make_host(Arc::clone(&fs));
    let env = TerminalEnv::default().with_tmux("/tmp/tmux-1000/default,123,0");

    let plan = host.plan("auto", &env).expect("plan");
    assert_eq!(plan.terminal, TerminalKind::Tmux);
    assert_eq!(plan.status_before, InstallStatus::NotConfigured);

    let receipt = host.apply("tmux", &env).expect("apply");
    assert!(receipt.applied);
    assert_eq!(receipt.status_after, InstallStatus::Configured);

    let grein_conf = fs
        .read_file("/home/alice/.config/tmux/grein.conf")
        .expect("grein.conf");
    assert!(grein_conf.contains("set -g xterm-keys on"));
    assert!(grein_conf.contains("set -g extended-keys always"));
    assert!(grein_conf.contains("set -g extended-keys-format csi-u"));
    assert!(grein_conf.contains("set -as terminal-features ',*:RGB:extkeys'"));
    assert!(grein_conf.contains("set -sg escape-time 10"));

    let tmux_conf = fs.read_file("/home/alice/.tmux.conf").expect(".tmux.conf");
    assert!(tmux_conf.contains("source-file -q \"/home/alice/.config/tmux/grein.conf\""));

    let second = host.apply("tmux", &env).expect("second");
    assert!(!second.applied);

    let revert = host.revert("tmux", &env).expect("revert");
    assert!(revert.reverted);
    assert_eq!(
        fs.read_file("/home/alice/.tmux.conf").as_deref(),
        Some("set -g mouse on\n")
    );
    assert!(!fs.has_file("/home/alice/.config/tmux/grein.conf"));
}

#[test]
fn test_tmux_quotes_snippet_path_with_spaces_and_handles_legacy_unquoted() {
    let fs = Arc::new(InMemoryConfigFs::new(
        "/Users/Alice Doe",
        None,
        OsFamily::MacOs,
    ));
    fs.seed_file("/Users/Alice Doe/.tmux.conf", "set -g mouse on\n");
    let host = make_host(Arc::clone(&fs));
    let env = TerminalEnv::default().with_tmux("/tmp/tmux-1000/default,123,0");

    let receipt = host.apply("tmux", &env).expect("apply");
    assert!(receipt.applied);
    assert_eq!(receipt.status_after, InstallStatus::Configured);

    let tmux_conf = fs
        .read_file("/Users/Alice Doe/.tmux.conf")
        .expect(".tmux.conf");
    assert!(
        tmux_conf.contains("source-file -q \"/Users/Alice Doe/.config/tmux/grein.conf\""),
        "expected quoted source-file path, got:\n{tmux_conf}"
    );

    let second = host.apply("tmux", &env).expect("second");
    assert!(!second.applied);
    assert_eq!(second.status_after, InstallStatus::Configured);

    let revert = host.revert("tmux", &env).expect("revert");
    assert!(revert.reverted);
    assert_eq!(
        fs.read_file("/Users/Alice Doe/.tmux.conf").as_deref(),
        Some("set -g mouse on\n")
    );
    assert!(!fs.has_file("/Users/Alice Doe/.config/tmux/grein.conf"));

    // Legacy unquoted include line must also be recognized as Configured and reverted cleanly.
    let legacy_fs = Arc::new(InMemoryConfigFs::new("/home/alice", None, OsFamily::Linux));
    legacy_fs.seed_file(
        "/home/alice/.tmux.conf",
        "set -g mouse on\nsource-file -q /home/alice/.config/tmux/grein.conf\n",
    );
    legacy_fs.seed_file(
        "/home/alice/.config/tmux/grein.conf",
        "set -g xterm-keys on\nset -g extended-keys always\nset -g extended-keys-format csi-u\nset -as terminal-features ',*:RGB:extkeys'\nset -sg escape-time 10\n",
    );
    let legacy_host = make_host(Arc::clone(&legacy_fs));
    let status = legacy_host.status(&env).expect("status");
    let tmux_entry = status
        .iter()
        .find(|e| e.kind == TerminalKind::Tmux)
        .expect("tmux entry");
    assert_eq!(tmux_entry.install_status, InstallStatus::Configured);

    let legacy_apply = legacy_host.apply("tmux", &env).expect("legacy apply");
    assert!(!legacy_apply.applied);

    let legacy_revert = legacy_host.revert("tmux", &env).expect("legacy revert");
    assert!(legacy_revert.reverted);
    assert_eq!(
        legacy_fs.read_file("/home/alice/.tmux.conf").as_deref(),
        Some("set -g mouse on\n")
    );
}

#[test]
fn test_alacritty_reverts_comma_adjacent_and_tilde_imports_without_backup() {
    let env = TerminalEnv::default().with_term_program("Alacritty");

    let fs_leading = Arc::new(InMemoryConfigFs::new("/home/alice", None, OsFamily::Linux));
    fs_leading.seed_file(
        "/home/alice/.config/alacritty/alacritty.toml",
        "[general]\nimport = [\"~/.config/alacritty/grein.toml\",\"/other.toml\"]\n",
    );
    let host_leading = make_host(Arc::clone(&fs_leading));
    let rev_leading = host_leading
        .revert("alacritty", &env)
        .expect("revert leading");
    assert!(rev_leading.reverted);
    assert_eq!(
        fs_leading
            .read_file("/home/alice/.config/alacritty/alacritty.toml")
            .as_deref(),
        Some("[general]\nimport = [\"/other.toml\"]\n")
    );

    let fs_middle = Arc::new(InMemoryConfigFs::new("/home/alice", None, OsFamily::Linux));
    fs_middle.seed_file(
        "/home/alice/.config/alacritty/alacritty.toml",
        "[general]\nimport = [\"/first.toml\",\"/home/alice/.config/alacritty/grein.toml\",\"/last.toml\"]\n",
    );
    let host_middle = make_host(Arc::clone(&fs_middle));
    let rev_middle = host_middle
        .revert("alacritty", &env)
        .expect("revert middle");
    assert!(rev_middle.reverted);
    let middle_after = fs_middle
        .read_file("/home/alice/.config/alacritty/alacritty.toml")
        .expect("middle after");
    assert!(
        middle_after == "[general]\nimport = [\"/first.toml\", \"/last.toml\"]\n"
            || middle_after == "[general]\nimport = [\"/first.toml\",\"/last.toml\"]\n",
        "unexpected middle revert: {middle_after}"
    );

    let fs_trailing = Arc::new(InMemoryConfigFs::new("/home/alice", None, OsFamily::Linux));
    fs_trailing.seed_file(
        "/home/alice/.config/alacritty/alacritty.toml",
        "[general]\nimport = [\"/first.toml\",\"/home/alice/.config/alacritty/grein.toml\"]\n",
    );
    let host_trailing = make_host(Arc::clone(&fs_trailing));
    let rev_trailing = host_trailing
        .revert("alacritty", &env)
        .expect("revert trailing");
    assert!(rev_trailing.reverted);
    assert_eq!(
        fs_trailing
            .read_file("/home/alice/.config/alacritty/alacritty.toml")
            .as_deref(),
        Some("[general]\nimport = [\"/first.toml\"]\n")
    );
}

#[test]
fn test_zellij_lifecycle_idempotency_and_revert() {
    let fs = Arc::new(InMemoryConfigFs::new("/home/alice", None, OsFamily::Linux));
    fs.seed_file(
        "/home/alice/.config/zellij/config.kdl",
        "theme \"default\"\n",
    );
    let host = make_host(Arc::clone(&fs));
    let env = TerminalEnv::default().with_zellij("0");

    let receipt = host.apply("auto", &env).expect("apply");
    assert!(receipt.applied);
    assert_eq!(receipt.terminal, TerminalKind::Zellij);
    assert_eq!(receipt.status_after, InstallStatus::Configured);

    let snippet = fs
        .read_file("/home/alice/.config/zellij/grein-snippet.kdl")
        .expect("grein-snippet.kdl");
    assert!(snippet.contains("support_kitty_keyboard_protocol true"));

    let config_kdl = fs
        .read_file("/home/alice/.config/zellij/config.kdl")
        .expect("config.kdl");
    assert!(config_kdl.contains("// BEGIN GREIN TERMINAL CONFIG"));
    assert!(config_kdl.contains("support_kitty_keyboard_protocol true"));

    let second = host.apply("zellij", &env).expect("second");
    assert!(!second.applied);

    let revert = host.revert("zellij", &env).expect("revert");
    assert!(revert.reverted);
    assert_eq!(
        fs.read_file("/home/alice/.config/zellij/config.kdl")
            .as_deref(),
        Some("theme \"default\"\n")
    );
    assert!(!fs.has_file("/home/alice/.config/zellij/grein-snippet.kdl"));
}

#[test]
fn test_host_rejects_unknown_and_unsupported_terminals() {
    let fs = Arc::new(InMemoryConfigFs::new("/home/alice", None, OsFamily::Linux));
    let host = make_host(fs);
    let env = TerminalEnv::default();

    let unknown = host
        .plan("not-a-terminal", &env)
        .expect_err("unknown terminal should fail");
    assert!(matches!(unknown, TerminalSetupError::UnknownTerminal(_)));

    let unsupported = host
        .plan("generic-xterm", &env)
        .expect_err("generic-xterm has no setup installer");
    assert!(matches!(
        unsupported,
        TerminalSetupError::UnsupportedTerminal(TerminalKind::GenericXterm)
    ));
}

#[test]
fn test_cli_terminal_status_and_setup_json_blackbox() {
    let temp = tempfile::tempdir().expect("tempdir");
    let xdg_dir = temp.path().join("xdg");

    let status_out = Command::cargo_bin("grein")
        .expect("grein bin")
        .args(["terminal", "status", "--json"])
        .env("HOME", temp.path())
        .env("XDG_CONFIG_HOME", &xdg_dir)
        .env("TERM", "xterm-256color")
        .env("TERM_PROGRAM", "ghostty")
        .env_remove("TMUX")
        .env_remove("ZELLIJ")
        .env_remove("ZELLIJ_SESSION_NAME")
        .env_remove("KITTY_WINDOW_ID")
        .env_remove("GREIN_TERMINAL")
        .output()
        .expect("run grein terminal status --json");

    assert!(
        status_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&status_out.stderr)
    );
    let status_stdout = String::from_utf8(status_out.stdout).expect("utf8 stdout");
    assert!(
        !status_stdout.contains('\x1b'),
        "JSON stdout must contain zero ANSI escapes: {status_stdout}"
    );
    let status_json: serde_json::Value =
        serde_json::from_str(&status_stdout).expect("valid status JSON");
    assert_eq!(status_json["active_terminal"], "ghostty");
    assert_eq!(status_json["entries"].as_array().expect("entries").len(), 8);

    let dry_run_out = Command::cargo_bin("grein")
        .expect("grein bin")
        .args(["terminal", "setup", "kitty", "--dry-run", "--json"])
        .env("HOME", temp.path())
        .env("XDG_CONFIG_HOME", &xdg_dir)
        .output()
        .expect("run grein terminal setup kitty --dry-run --json");

    assert!(
        dry_run_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&dry_run_out.stderr)
    );
    let dry_stdout = String::from_utf8(dry_run_out.stdout).expect("utf8 stdout");
    assert!(
        !dry_stdout.contains('\x1b'),
        "JSON stdout must contain zero ANSI escapes: {dry_stdout}"
    );
    let dry_json: serde_json::Value = serde_json::from_str(&dry_stdout).expect("valid plan JSON");
    assert_eq!(dry_json["terminal"], "kitty");
    assert_eq!(dry_json["dry_run"], true);
    assert_eq!(dry_json["status_before"], "not-configured");
    assert_eq!(dry_json["changes"].as_array().expect("changes").len(), 2);
    assert!(
        !xdg_dir.join("kitty/grein.conf").exists(),
        "dry-run must not write files"
    );

    let apply_out = Command::cargo_bin("grein")
        .expect("grein bin")
        .args(["terminal", "setup", "kitty", "--apply", "--json"])
        .env("HOME", temp.path())
        .env("XDG_CONFIG_HOME", &xdg_dir)
        .output()
        .expect("run grein terminal setup kitty --apply --json");
    assert!(apply_out.status.success());
    let apply_stdout = String::from_utf8(apply_out.stdout).expect("utf8 stdout");
    assert!(!apply_stdout.contains('\x1b'));
    let apply_json: serde_json::Value =
        serde_json::from_str(&apply_stdout).expect("valid receipt JSON");
    assert_eq!(apply_json["applied"], true);
    assert_eq!(apply_json["status_after"], "configured");
    assert!(xdg_dir.join("kitty/grein.conf").exists());

    let revert_out = Command::cargo_bin("grein")
        .expect("grein bin")
        .args(["terminal", "setup", "kitty", "--revert", "--json"])
        .env("HOME", temp.path())
        .env("XDG_CONFIG_HOME", &xdg_dir)
        .output()
        .expect("run grein terminal setup kitty --revert --json");
    assert!(revert_out.status.success());
    let revert_stdout = String::from_utf8(revert_out.stdout).expect("utf8 stdout");
    assert!(!revert_stdout.contains('\x1b'));
    let revert_json: serde_json::Value =
        serde_json::from_str(&revert_stdout).expect("valid revert JSON");
    assert_eq!(revert_json["reverted"], true);
    assert!(!xdg_dir.join("kitty/grein.conf").exists());

    let err_out = Command::cargo_bin("grein")
        .expect("grein bin")
        .args(["terminal", "setup", "unknown-app", "--dry-run", "--json"])
        .env("HOME", temp.path())
        .env("XDG_CONFIG_HOME", &xdg_dir)
        .output()
        .expect("run unknown app");
    assert!(!err_out.status.success());
    assert!(
        err_out.stdout.is_empty(),
        "stdout must be empty on error, got: {}",
        String::from_utf8_lossy(&err_out.stdout)
    );
    assert!(!err_out.stderr.is_empty());
}

#[test]
fn test_wezterm_handles_trailing_comment_table_literal_and_builder_returns() {
    let env = TerminalEnv::default().with_term_program("WezTerm");

    // 1. `return config -- comment`
    let fs_comment = Arc::new(InMemoryConfigFs::new("/home/alice", None, OsFamily::Linux));
    let src_comment = "local config = {}\nreturn config -- trailing comment\n";
    fs_comment.seed_file("/home/alice/.wezterm.lua", src_comment);
    let host_comment = make_host(Arc::clone(&fs_comment));
    let receipt = host_comment.apply("wezterm", &env).expect("apply comment");
    assert!(receipt.applied);
    assert!(
        receipt.warnings.is_empty(),
        "warnings: {:?}",
        receipt.warnings
    );
    let updated = fs_comment.read_file("/home/alice/.wezterm.lua").unwrap();
    let block_pos = updated.find("-- BEGIN GREIN TERMINAL CONFIG").unwrap();
    let ret_pos = updated.find("return config -- trailing comment").unwrap();
    assert!(
        block_pos < ret_pos,
        "loader block must precede return:\n{updated}"
    );
    let rev = host_comment
        .revert("wezterm", &env)
        .expect("revert comment");
    assert!(rev.reverted);
    assert_eq!(
        fs_comment.read_file("/home/alice/.wezterm.lua").as_deref(),
        Some(src_comment)
    );

    // 2. `return { ... }`
    let fs_table = Arc::new(InMemoryConfigFs::new("/home/alice", None, OsFamily::Linux));
    let src_table = "return {\n  font_size = 14,\n}\n";
    fs_table.seed_file("/home/alice/.wezterm.lua", src_table);
    let host_table = make_host(Arc::clone(&fs_table));
    let receipt = host_table
        .apply("wezterm", &env)
        .expect("apply table return");
    assert!(receipt.applied);
    let updated_table = fs_table.read_file("/home/alice/.wezterm.lua").unwrap();
    let block_pos = updated_table
        .find("-- BEGIN GREIN TERMINAL CONFIG")
        .unwrap();
    let last_ret = updated_table.rfind("return ").unwrap();
    assert!(
        block_pos < last_ret,
        "loader block must precede final return:\n{updated_table}"
    );
    assert!(
        !updated_table[last_ret..].contains("_grein_ok"),
        "nothing executable may appear after return:\n{updated_table}"
    );
    let rev = host_table.revert("wezterm", &env).expect("revert table");
    assert!(rev.reverted);
    assert_eq!(
        fs_table.read_file("/home/alice/.wezterm.lua").as_deref(),
        Some(src_table)
    );

    // 3. `return wezterm.config_builder()`
    let fs_builder = Arc::new(InMemoryConfigFs::new("/home/alice", None, OsFamily::Linux));
    let src_builder = "local wezterm = require('wezterm')\nreturn wezterm.config_builder()\n";
    fs_builder.seed_file("/home/alice/.wezterm.lua", src_builder);
    let host_builder = make_host(Arc::clone(&fs_builder));
    let receipt = host_builder.apply("wezterm", &env).expect("apply builder");
    assert!(receipt.applied);
    let updated_builder = fs_builder.read_file("/home/alice/.wezterm.lua").unwrap();
    let block_pos = updated_builder
        .find("-- BEGIN GREIN TERMINAL CONFIG")
        .unwrap();
    let last_ret = updated_builder.rfind("return ").unwrap();
    assert!(
        block_pos < last_ret,
        "loader block must precede final return:\n{updated_builder}"
    );
    let rev = host_builder
        .revert("wezterm", &env)
        .expect("revert builder");
    assert!(rev.reverted);
    assert_eq!(
        fs_builder.read_file("/home/alice/.wezterm.lua").as_deref(),
        Some(src_builder)
    );

    // 4. Bare / multi-value `return` must fail with InvalidConfig rather than appending after return.
    let fs_multi = Arc::new(InMemoryConfigFs::new("/home/alice", None, OsFamily::Linux));
    fs_multi.seed_file("/home/alice/.wezterm.lua", "return a, b\n");
    let err = make_host(fs_multi)
        .apply("wezterm", &env)
        .expect_err("multi-value return must fail cleanly");
    assert!(matches!(err, TerminalSetupError::InvalidConfig { .. }));
}

#[test]
fn test_apple_terminal_backup_uses_live_cfprefsd_bytes_over_stale_disk() {
    let fs = Arc::new(InMemoryConfigFs::new("/Users/alice", None, OsFamily::MacOs));

    let make_plist = |font_name: &str| {
        let mut basic = Dictionary::new();
        basic.insert("FontName".to_string(), Value::String(font_name.to_string()));
        let mut ws = Dictionary::new();
        ws.insert("Basic".to_string(), Value::Dictionary(basic));
        let mut root = Dictionary::new();
        root.insert(
            "Default Window Settings".to_string(),
            Value::String("Basic".to_string()),
        );
        root.insert("Window Settings".to_string(), Value::Dictionary(ws));
        encode_binary_plist(&Value::Dictionary(root))
    };

    let stale_disk_bytes = make_plist("StaleDiskFont");
    let live_cfprefsd_bytes = make_plist("LiveCfprefsdFont");

    fs.seed_bytes(
        "/Users/alice/Library/Preferences/com.apple.Terminal.plist",
        &stale_disk_bytes,
    );
    // Simulate cfprefsd having newer preferences in memory than the on-disk plist file.
    // We inject a separate cached export file and hook `export`? No, let's check:
    // InMemoryConfigFs currently reads `plist_path` on `defaults export`. Let's seed
    // `live_cfprefsd_bytes` via `command_outputs` or an explicit live_plist override!
    // For now, test via `defaults export` returning `live_cfprefsd_bytes`:
    let host = make_host(Arc::clone(&fs));
    let env = TerminalEnv::default().with_term_program("Apple_Terminal");
    fs.state.lock().unwrap().live_export_bytes = Some(live_cfprefsd_bytes.clone());

    let receipt = host.apply("apple-terminal", &env).expect("apply");
    assert!(receipt.applied);
    let backup = fs
        .read_bytes_file("/Users/alice/Library/Preferences/com.apple.Terminal.plist.grein.bak")
        .expect("backup written");
    assert_eq!(
        backup, live_cfprefsd_bytes,
        "backup must contain live cfprefsd bytes rather than stale on-disk bytes"
    );
}

#[test]
fn test_zellij_ignores_commented_out_setting_when_checking_status() {
    let env = TerminalEnv::default().with_zellij("0");

    let fs_commented = Arc::new(InMemoryConfigFs::new("/home/alice", None, OsFamily::Linux));
    fs_commented.seed_file(
        "/home/alice/.config/zellij/grein-snippet.kdl",
        "// Grein Zellij keyboard protocol snippet\nsupport_kitty_keyboard_protocol true\n",
    );
    fs_commented.seed_file(
        "/home/alice/.config/zellij/config.kdl",
        "// BEGIN GREIN TERMINAL CONFIG\n// support_kitty_keyboard_protocol true\n// END GREIN TERMINAL CONFIG\n",
    );
    let status = make_host(fs_commented).status(&env).expect("status");
    let zellij = status
        .iter()
        .find(|e| e.kind == TerminalKind::Zellij)
        .expect("zellij");
    assert_ne!(
        zellij.install_status,
        InstallStatus::Configured,
        "commented-out setting inside marked block must not count as Configured"
    );

    let fs_outside = Arc::new(InMemoryConfigFs::new("/home/alice", None, OsFamily::Linux));
    fs_outside.seed_file(
        "/home/alice/.config/zellij/grein-snippet.kdl",
        "// Grein Zellij keyboard protocol snippet\nsupport_kitty_keyboard_protocol true\n",
    );
    fs_outside.seed_file(
        "/home/alice/.config/zellij/config.kdl",
        "// support_kitty_keyboard_protocol true\n// BEGIN GREIN TERMINAL CONFIG\n// END GREIN TERMINAL CONFIG\n",
    );
    let status2 = make_host(fs_outside).status(&env).expect("status2");
    let zellij2 = status2
        .iter()
        .find(|e| e.kind == TerminalKind::Zellij)
        .expect("zellij2");
    assert_ne!(
        zellij2.install_status,
        InstallStatus::Configured,
        "commented-out setting outside empty marked block must not count as Configured"
    );
}

#[test]
fn test_alacritty_handles_string_general_import_and_parse_errors() {
    let env = TerminalEnv::default().with_term_program("Alacritty");

    let fs_str = Arc::new(InMemoryConfigFs::new("/home/alice", None, OsFamily::Linux));
    fs_str.seed_file(
        "/home/alice/.config/alacritty/alacritty.toml",
        "[general]\nimport = \"~/.config/alacritty/theme.toml\"\n",
    );
    let host_str = make_host(Arc::clone(&fs_str));
    let receipt = host_str
        .apply("alacritty", &env)
        .expect("apply string import");
    assert!(receipt.applied);
    let updated = fs_str
        .read_file("/home/alice/.config/alacritty/alacritty.toml")
        .unwrap();
    assert!(updated.contains("theme.toml"));
    assert!(updated.contains("/home/alice/.config/alacritty/grein.toml"));

    let fs_str_only = Arc::new(InMemoryConfigFs::new("/home/alice", None, OsFamily::Linux));
    fs_str_only.seed_file(
        "/home/alice/.config/alacritty/alacritty.toml",
        "[general]\nimport = \"/home/alice/.config/alacritty/grein.toml\"\n",
    );
    let rev = make_host(Arc::clone(&fs_str_only))
        .revert("alacritty", &env)
        .expect("revert string import");
    assert!(rev.reverted);
    assert!(!fs_str_only.has_file("/home/alice/.config/alacritty/alacritty.toml"));

    let fs_bad = Arc::new(InMemoryConfigFs::new("/home/alice", None, OsFamily::Linux));
    fs_bad.seed_file(
        "/home/alice/.config/alacritty/alacritty.toml",
        "[general\nbad =\n",
    );
    let err = make_host(fs_bad)
        .revert("alacritty", &env)
        .expect_err("invalid TOML must error on revert");
    assert!(matches!(err, TerminalSetupError::InvalidConfig { .. }));
}
