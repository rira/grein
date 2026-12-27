use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use grein_tui::terminal::{TerminalEnv, TerminalKind};

use crate::terminal::host::TerminalSetupHost;
use crate::terminal::port::{ConfigFsPort, OsFamily, TerminalSetupError, TerminalSetupProvider};
use crate::terminal::providers::{
    default_providers, has_marked_block, strip_marked_block, upsert_marked_block,
    AlacrittySetupProvider, AppleTerminalSetupProvider, KittySetupProvider, WezTermSetupProvider,
    ZellijSetupProvider,
};

#[derive(Default)]
struct MemoryFsState {
    files: HashMap<PathBuf, Vec<u8>>,
    fail_write_path: Option<PathBuf>,
    fail_write_on_attempt: HashMap<PathBuf, usize>,
    write_attempts: HashMap<PathBuf, usize>,
    fail_command: Option<(String, String)>,
    commands: Vec<(String, Vec<String>)>,
}

struct MemoryConfigFs {
    home: PathBuf,
    os: OsFamily,
    state: Mutex<MemoryFsState>,
}

impl MemoryConfigFs {
    fn new(home: &str, os: OsFamily) -> Self {
        Self {
            home: PathBuf::from(home),
            os,
            state: Mutex::new(MemoryFsState::default()),
        }
    }

    fn seed(&self, path: &str, content: &str) {
        self.state
            .lock()
            .expect("lock")
            .files
            .insert(PathBuf::from(path), content.as_bytes().to_vec());
    }

    fn read(&self, path: &str) -> Option<String> {
        self.state
            .lock()
            .expect("lock")
            .files
            .get(Path::new(path))
            .map(|b| String::from_utf8_lossy(b).into_owned())
    }

    fn exists_str(&self, path: &str) -> bool {
        self.state
            .lock()
            .expect("lock")
            .files
            .contains_key(Path::new(path))
    }
}

impl ConfigFsPort for MemoryConfigFs {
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
        Ok(self
            .state
            .lock()
            .expect("lock")
            .files
            .get(path)
            .map(|b| String::from_utf8_lossy(b).into_owned()))
    }

    fn read_bytes(&self, path: &Path) -> Result<Option<Vec<u8>>, TerminalSetupError> {
        Ok(self.state.lock().expect("lock").files.get(path).cloned())
    }

    fn write_atomic(&self, path: &Path, content: &str) -> Result<(), TerminalSetupError> {
        self.write_bytes_atomic(path, content.as_bytes())
    }

    fn write_bytes_atomic(&self, path: &Path, bytes: &[u8]) -> Result<(), TerminalSetupError> {
        let mut state = self.state.lock().expect("lock");
        let attempt = {
            let entry = state.write_attempts.entry(path.to_path_buf()).or_insert(0);
            *entry += 1;
            *entry
        };
        if state.fail_write_path.as_deref() == Some(path)
            || state.fail_write_on_attempt.get(path).copied() == Some(attempt)
        {
            return Err(TerminalSetupError::Io {
                path: path.to_path_buf(),
                message: "simulated write failure".to_string(),
            });
        }
        state.files.insert(path.to_path_buf(), bytes.to_vec());
        Ok(())
    }

    fn copy_file(&self, from: &Path, to: &Path) -> Result<(), TerminalSetupError> {
        let bytes = self
            .read_bytes(from)?
            .ok_or_else(|| TerminalSetupError::Io {
                path: from.to_path_buf(),
                message: "not found".to_string(),
            })?;
        self.write_bytes_atomic(to, &bytes)
    }

    fn remove_file(&self, path: &Path) -> Result<(), TerminalSetupError> {
        self.state.lock().expect("lock").files.remove(path);
        Ok(())
    }

    fn is_process_running(&self, _name: &str) -> bool {
        false
    }

    fn run_command(&self, program: &str, args: &[&str]) -> Result<String, TerminalSetupError> {
        let mut state = self.state.lock().expect("lock");
        state.commands.push((
            program.to_string(),
            args.iter().map(|s| (*s).to_string()).collect(),
        ));
        if let Some((ref fail_prog, ref fail_sub)) = state.fail_command {
            if program == fail_prog && args.first().copied() == Some(fail_sub.as_str()) {
                return Err(TerminalSetupError::CommandFailed {
                    program: program.to_string(),
                    message: "simulated command failure".to_string(),
                });
            }
        }
        if program == "defaults" && args.first() == Some(&"import") {
            if let Some(import_path) = args.get(2) {
                if let Some(bytes) = state.files.get(Path::new(import_path)).cloned() {
                    let plist_path = self
                        .home
                        .join("Library/Preferences/com.apple.Terminal.plist");
                    state.files.insert(plist_path, bytes);
                }
            }
        }
        Ok(String::new())
    }
}

fn encode_binary_plist(value: &::plist::Value) -> Vec<u8> {
    let mut bytes = Vec::new();
    ::plist::to_writer_binary(&mut bytes, value).expect("encode binary plist");
    bytes
}

fn make_terminal_plist(extra_font: Option<&str>) -> Vec<u8> {
    let mut basic = ::plist::Dictionary::new();
    if let Some(font) = extra_font {
        basic.insert(
            "FontName".to_string(),
            ::plist::Value::String(font.to_string()),
        );
    }
    let mut window_settings = ::plist::Dictionary::new();
    window_settings.insert("Basic".to_string(), ::plist::Value::Dictionary(basic));
    let mut root = ::plist::Dictionary::new();
    root.insert(
        "Default Window Settings".to_string(),
        ::plist::Value::String("Basic".to_string()),
    );
    root.insert(
        "Window Settings".to_string(),
        ::plist::Value::Dictionary(window_settings),
    );
    encode_binary_plist(&::plist::Value::Dictionary(root))
}

#[test]
fn revert_preserves_post_apply_user_edits_and_keeps_backup_for_line_include() {
    let fs = MemoryConfigFs::new("/home/alice", OsFamily::Linux);
    fs.seed("/home/alice/.config/kitty/kitty.conf", "font_size 13.0\n");
    let env = TerminalEnv::default();

    let receipt = KittySetupProvider.apply_setup(&env, &fs).expect("apply");
    assert!(receipt.applied);
    assert!(fs.exists_str("/home/alice/.config/kitty/kitty.conf.grein.bak"));

    let mut edited = fs
        .read("/home/alice/.config/kitty/kitty.conf")
        .expect("kitty.conf");
    edited.push_str("background_opacity 0.85\n");
    fs.seed("/home/alice/.config/kitty/kitty.conf", &edited);

    let revert = KittySetupProvider.revert_setup(&env, &fs).expect("revert");
    assert!(revert.reverted);
    assert!(
        revert
            .warnings
            .iter()
            .any(|w| w.contains("surgically stripped Grein changes")),
        "expected surgical strip warning, got {:?}",
        revert.warnings
    );
    assert_eq!(
        fs.read("/home/alice/.config/kitty/kitty.conf").as_deref(),
        Some("font_size 13.0\nbackground_opacity 0.85\n")
    );
    assert!(!fs.exists_str("/home/alice/.config/kitty/grein.conf"));
    assert_eq!(
        fs.read("/home/alice/.config/kitty/kitty.conf.grein.bak")
            .as_deref(),
        Some("font_size 13.0\n")
    );
}

#[test]
fn revert_preserves_post_apply_user_edits_and_keeps_backup_for_alacritty_toml() {
    let fs = MemoryConfigFs::new("/home/alice", OsFamily::Linux);
    fs.seed(
        "/home/alice/.config/alacritty/alacritty.toml",
        "[font]\nsize = 12\n",
    );
    let env = TerminalEnv::default();

    AlacrittySetupProvider
        .apply_setup(&env, &fs)
        .expect("apply");
    let mut edited = fs
        .read("/home/alice/.config/alacritty/alacritty.toml")
        .expect("alacritty.toml");
    edited.push_str("\n[window]\nopacity = 0.9\n");
    fs.seed("/home/alice/.config/alacritty/alacritty.toml", &edited);

    let revert = AlacrittySetupProvider
        .revert_setup(&env, &fs)
        .expect("revert");
    assert!(revert.reverted);
    assert!(!revert.warnings.is_empty());

    let after = fs
        .read("/home/alice/.config/alacritty/alacritty.toml")
        .expect("after");
    assert!(after.contains("[font]\nsize = 12"));
    assert!(after.contains("[window]\nopacity = 0.9"));
    assert!(!after.contains("grein.toml"));
    assert!(!fs.exists_str("/home/alice/.config/alacritty/grein.toml"));
    assert_eq!(
        fs.read("/home/alice/.config/alacritty/alacritty.toml.grein.bak")
            .as_deref(),
        Some("[font]\nsize = 12\n")
    );
}

#[test]
fn revert_preserves_post_apply_user_edits_and_keeps_backup_for_wezterm_lua() {
    let fs = MemoryConfigFs::new("/home/alice", OsFamily::Linux);
    fs.seed(
        "/home/alice/.wezterm.lua",
        "local config = {}\nreturn config\n",
    );
    let env = TerminalEnv::default();

    WezTermSetupProvider.apply_setup(&env, &fs).expect("apply");
    let current = fs.read("/home/alice/.wezterm.lua").expect(".wezterm.lua");
    let edited = current.replacen("return config", "config.font_size = 16\nreturn config", 1);
    fs.seed("/home/alice/.wezterm.lua", &edited);

    let revert = WezTermSetupProvider
        .revert_setup(&env, &fs)
        .expect("revert");
    assert!(revert.reverted);
    assert!(!revert.warnings.is_empty());

    let after = fs.read("/home/alice/.wezterm.lua").expect("after");
    assert!(after.contains("config.font_size = 16"));
    assert!(after.contains("return config"));
    assert!(!after.contains("BEGIN GREIN TERMINAL CONFIG"));
    assert!(!fs.exists_str("/home/alice/.config/wezterm/grein.lua"));
    assert_eq!(
        fs.read("/home/alice/.wezterm.lua.grein.bak").as_deref(),
        Some("local config = {}\nreturn config\n")
    );
}

#[test]
fn revert_does_not_clobber_user_edits_when_grein_line_already_removed() {
    let fs = MemoryConfigFs::new("/home/alice", OsFamily::Linux);
    fs.seed("/home/alice/.config/kitty/kitty.conf", "font_size 13.0\n");
    let env = TerminalEnv::default();

    KittySetupProvider.apply_setup(&env, &fs).expect("apply");
    fs.seed("/home/alice/.config/kitty/kitty.conf", "font_size 16.0\n");

    let revert = KittySetupProvider.revert_setup(&env, &fs).expect("revert");
    assert!(revert.reverted);
    assert!(
        revert
            .warnings
            .iter()
            .any(|w| w.contains("no Grein changes remained to strip")
                && !w.contains("surgically stripped")),
        "expected accurate no-strip warning, got {:?}",
        revert.warnings
    );
    assert_eq!(
        fs.read("/home/alice/.config/kitty/kitty.conf").as_deref(),
        Some("font_size 16.0\n")
    );
    assert!(fs.exists_str("/home/alice/.config/kitty/kitty.conf.grein.bak"));
    assert!(!fs.exists_str("/home/alice/.config/kitty/grein.conf"));
}

#[test]
fn revert_restores_backup_and_removes_bak_when_unmodified() {
    let fs = MemoryConfigFs::new("/home/alice", OsFamily::Linux);
    let original = "local config = {}\nreturn config\n";
    fs.seed("/home/alice/.wezterm.lua", original);
    let env = TerminalEnv::default();

    WezTermSetupProvider.apply_setup(&env, &fs).expect("apply");
    let revert = WezTermSetupProvider
        .revert_setup(&env, &fs)
        .expect("revert");
    assert!(revert.reverted);
    assert!(revert.warnings.is_empty());
    assert_eq!(
        fs.read("/home/alice/.wezterm.lua").as_deref(),
        Some(original)
    );
    assert!(!fs.exists_str("/home/alice/.wezterm.lua.grein.bak"));
    assert!(!fs.exists_str("/home/alice/.config/wezterm/grein.lua"));
}

#[test]
fn host_detects_active_terminal_from_providers_without_registry() {
    let fs = Arc::new(MemoryConfigFs::new("/home/alice", OsFamily::Linux));
    let host = TerminalSetupHost::new(default_providers(), fs);

    let tmux_over_ghostty = TerminalEnv {
        tmux: Some("/tmp/tmux-1000/default,1,0".to_string()),
        ghostty_resources_dir: Some("/usr/share/ghostty".to_string()),
        ..TerminalEnv::default()
    };
    assert_eq!(host.active_terminal(&tmux_over_ghostty), TerminalKind::Tmux);

    let zellij_over_kitty = TerminalEnv {
        zellij_session_name: Some("dev".to_string()),
        kitty_window_id: Some("1".to_string()),
        ..TerminalEnv::default()
    };
    assert_eq!(
        host.active_terminal(&zellij_over_kitty),
        TerminalKind::Zellij
    );

    let ghostty_term = TerminalEnv {
        term: Some("xterm-ghostty".to_string()),
        ..TerminalEnv::default()
    };
    assert_eq!(host.active_terminal(&ghostty_term), TerminalKind::Ghostty);

    let iterm2_tp = TerminalEnv::default().with_term_program("iTerm2");
    assert_eq!(host.active_terminal(&iterm2_tp), TerminalKind::ITerm2);

    let alacritty_term = TerminalEnv {
        term: Some("alacritty-direct".to_string()),
        ..TerminalEnv::default()
    };
    assert_eq!(
        host.active_terminal(&alacritty_term),
        TerminalKind::Alacritty
    );

    let plain = TerminalEnv {
        term: Some("xterm-256color".to_string()),
        ..TerminalEnv::default()
    };
    assert_eq!(host.active_terminal(&plain), TerminalKind::GenericXterm);
}

#[test]
fn host_active_terminal_matches_origin_main_precedence() {
    let fs = Arc::new(MemoryConfigFs::new("/home/alice", OsFamily::Linux));
    let host = TerminalSetupHost::new(default_providers(), fs);

    let wezterm_over_apple_tp = TerminalEnv {
        wezterm_executable: Some("/usr/bin/wezterm".to_string()),
        term_program: Some("Apple_Terminal".to_string()),
        ..TerminalEnv::default()
    };
    assert_eq!(
        host.active_terminal(&wezterm_over_apple_tp),
        TerminalKind::WezTerm
    );

    let kitty_over_zellij_tp = TerminalEnv {
        kitty_window_id: Some("1".to_string()),
        term_program: Some("zellij".to_string()),
        ..TerminalEnv::default()
    };
    assert_eq!(
        host.active_terminal(&kitty_over_zellij_tp),
        TerminalKind::Kitty
    );

    let kitty_over_ghostty_env = TerminalEnv {
        kitty_window_id: Some("1".to_string()),
        ghostty_resources_dir: Some("/usr/share/ghostty".to_string()),
        ..TerminalEnv::default()
    };
    assert_eq!(
        host.active_terminal(&kitty_over_ghostty_env),
        TerminalKind::Kitty
    );

    let tmux_over_zellij_tp = TerminalEnv {
        tmux: Some("/tmp/tmux-1000/default,1,0".to_string()),
        term_program: Some("zellij".to_string()),
        ..TerminalEnv::default()
    };
    assert_eq!(
        host.active_terminal(&tmux_over_zellij_tp),
        TerminalKind::Tmux
    );
}

#[test]
fn strip_marked_block_rejects_malformed_markers_and_round_trips_cleanly() {
    let path = Path::new("/home/alice/.config/zellij/config.kdl");
    let begin = "// BEGIN GREIN TERMINAL CONFIG";
    let end = "// END GREIN TERMINAL CONFIG";

    let missing_end = format!("before\n{begin}\ninside\nafter\n");
    let err = strip_marked_block(path, &missing_end, begin, end).expect_err("missing end");
    assert!(matches!(err, TerminalSetupError::InvalidConfig { .. }));

    let stray_end = format!("before\n{end}\nafter\n");
    let err = strip_marked_block(path, &stray_end, begin, end).expect_err("stray end");
    assert!(matches!(err, TerminalSetupError::InvalidConfig { .. }));

    let reversed = format!("before\n{end}\nmiddle\n{begin}\nafter\n");
    let err = strip_marked_block(path, &reversed, begin, end).expect_err("reversed markers");
    assert!(matches!(err, TerminalSetupError::InvalidConfig { .. }));

    let nested = format!("before\n{begin}\n{begin}\ninner\n{end}\nafter\n");
    let err = strip_marked_block(path, &nested, begin, end).expect_err("nested begin");
    assert!(matches!(err, TerminalSetupError::InvalidConfig { .. }));

    let no_markers = "theme \"nord\"";
    assert_eq!(
        strip_marked_block(path, no_markers, begin, end).expect("no markers"),
        no_markers
    );

    let upserted = upsert_marked_block(
        path,
        Some("theme \"nord\"\n"),
        begin,
        end,
        "support_kitty_keyboard_protocol true",
    )
    .expect("upsert");
    assert!(upserted.contains(begin));
    assert!(upserted.contains(end));
    assert!(upserted.contains("theme \"nord\""));

    let stripped = strip_marked_block(path, &upserted, begin, end).expect("strip");
    assert_eq!(stripped, "theme \"nord\"\n");
}

#[test]
fn wezterm_and_zellij_refuse_malformed_markers_without_truncating() {
    let env = TerminalEnv::default();

    let wez_fs = MemoryConfigFs::new("/home/alice", OsFamily::Linux);
    let broken_lua = "local config = {}\n-- BEGIN GREIN TERMINAL CONFIG\nreturn config\n";
    wez_fs.seed("/home/alice/.wezterm.lua", broken_lua);
    let err = WezTermSetupProvider
        .apply_setup(&env, &wez_fs)
        .expect_err("wezterm apply must fail on unterminated marker");
    assert!(matches!(err, TerminalSetupError::InvalidConfig { .. }));
    assert_eq!(
        wez_fs.read("/home/alice/.wezterm.lua").as_deref(),
        Some(broken_lua)
    );
    assert!(
        !wez_fs.exists_str("/home/alice/.config/wezterm/grein.lua"),
        "snippet must not be written when main config update fails"
    );

    let err = WezTermSetupProvider
        .revert_setup(&env, &wez_fs)
        .expect_err("wezterm revert must fail on unterminated marker");
    assert!(matches!(err, TerminalSetupError::InvalidConfig { .. }));
    assert_eq!(
        wez_fs.read("/home/alice/.wezterm.lua").as_deref(),
        Some(broken_lua)
    );

    let zellij_fs = MemoryConfigFs::new("/home/alice", OsFamily::Linux);
    let broken_kdl = "theme \"nord\"\n// BEGIN GREIN TERMINAL CONFIG\nkeybinds {}\n";
    zellij_fs.seed("/home/alice/.config/zellij/config.kdl", broken_kdl);
    let err = ZellijSetupProvider
        .apply_setup(&env, &zellij_fs)
        .expect_err("zellij apply must fail on unterminated marker");
    assert!(matches!(err, TerminalSetupError::InvalidConfig { .. }));
    assert_eq!(
        zellij_fs
            .read("/home/alice/.config/zellij/config.kdl")
            .as_deref(),
        Some(broken_kdl)
    );
    assert!(
        !zellij_fs.exists_str("/home/alice/.config/zellij/grein-snippet.kdl"),
        "snippet must not be written when main config update fails"
    );
}

#[test]
fn apply_two_file_setup_rolls_back_snippet_on_main_write_failure() {
    let env = TerminalEnv::default();

    let fs_new = MemoryConfigFs::new("/home/alice", OsFamily::Linux);
    fs_new.seed("/home/alice/.config/kitty/kitty.conf", "font_size 12\n");
    fs_new.state.lock().expect("lock").fail_write_path =
        Some(PathBuf::from("/home/alice/.config/kitty/kitty.conf"));
    let err = KittySetupProvider
        .apply_setup(&env, &fs_new)
        .expect_err("expected simulated write failure");
    assert!(matches!(err, TerminalSetupError::Io { .. }));
    assert!(!fs_new.exists_str("/home/alice/.config/kitty/grein.conf"));
    assert!(!fs_new.exists_str("/home/alice/.config/kitty/kitty.conf.grein.bak"));
    assert_eq!(
        fs_new
            .read("/home/alice/.config/kitty/kitty.conf")
            .as_deref(),
        Some("font_size 12\n")
    );

    let fs_existing = MemoryConfigFs::new("/home/alice", OsFamily::Linux);
    fs_existing.seed("/home/alice/.config/kitty/kitty.conf", "font_size 12\n");
    fs_existing.seed("/home/alice/.config/kitty/grein.conf", "old_snippet 1\n");
    fs_existing.state.lock().expect("lock").fail_write_path =
        Some(PathBuf::from("/home/alice/.config/kitty/kitty.conf"));
    let err = KittySetupProvider
        .apply_setup(&env, &fs_existing)
        .expect_err("expected simulated write failure");
    assert!(matches!(err, TerminalSetupError::Io { .. }));
    assert_eq!(
        fs_existing
            .read("/home/alice/.config/kitty/grein.conf")
            .as_deref(),
        Some("old_snippet 1\n")
    );
    assert!(!fs_existing.exists_str("/home/alice/.config/kitty/grein.conf.grein.bak"));
    assert!(!fs_existing.exists_str("/home/alice/.config/kitty/kitty.conf.grein.bak"));
}

#[test]
fn apply_two_file_setup_invalid_main_config_does_not_write_snippet() {
    let env = TerminalEnv::default();
    let fs = MemoryConfigFs::new("/home/alice", OsFamily::Linux);
    fs.seed(
        "/home/alice/.config/alacritty/alacritty.toml",
        "[broken toml =\n",
    );

    let err = AlacrittySetupProvider
        .apply_setup(&env, &fs)
        .expect_err("invalid toml must fail");
    assert!(matches!(err, TerminalSetupError::InvalidConfig { .. }));
    assert!(!fs.exists_str("/home/alice/.config/alacritty/grein.toml"));
    assert!(!fs.exists_str("/home/alice/.config/alacritty/alacritty.toml.grein.bak"));
}

#[test]
fn apple_terminal_apply_rolls_back_snippet_on_defaults_import_failure() {
    let env = TerminalEnv::default();
    let fs = MemoryConfigFs::new("/home/alice", OsFamily::MacOs);
    let plist_path = PathBuf::from("/home/alice/Library/Preferences/com.apple.Terminal.plist");
    fs.state
        .lock()
        .expect("lock")
        .files
        .insert(plist_path, make_terminal_plist(Some("SFMono")));
    fs.state.lock().expect("lock").fail_command =
        Some(("defaults".to_string(), "import".to_string()));

    let err = AppleTerminalSetupProvider
        .apply_setup(&env, &fs)
        .expect_err("simulated defaults import failure");
    assert!(matches!(err, TerminalSetupError::CommandFailed { .. }));
    assert!(!fs.exists_str("/home/alice/.config/grein/apple-terminal/grein.terminal"));
    assert!(!fs.exists_str("/home/alice/Library/Preferences/com.apple.Terminal.plist.grein.bak"));
}

#[test]
fn apple_terminal_revert_refuses_diverged_plist_and_restores_unmodified() {
    let env = TerminalEnv::default();
    let fs = MemoryConfigFs::new("/home/alice", OsFamily::MacOs);
    let plist_path = PathBuf::from("/home/alice/Library/Preferences/com.apple.Terminal.plist");
    let bak_path =
        PathBuf::from("/home/alice/Library/Preferences/com.apple.Terminal.plist.grein.bak");
    let original = make_terminal_plist(Some("SFMono"));
    fs.state
        .lock()
        .expect("lock")
        .files
        .insert(plist_path.clone(), original.clone());

    let receipt = AppleTerminalSetupProvider
        .apply_setup(&env, &fs)
        .expect("apply");
    assert!(receipt.applied);
    assert!(fs.exists(&bak_path));

    let diverged = make_terminal_plist(Some("JetBrainsMono"));
    fs.state
        .lock()
        .expect("lock")
        .files
        .insert(plist_path.clone(), diverged.clone());
    fs.state.lock().expect("lock").commands.clear();

    let err = AppleTerminalSetupProvider
        .revert_setup(&env, &fs)
        .expect_err("diverged plist must refuse revert");
    assert!(matches!(err, TerminalSetupError::InvalidConfig { .. }));
    assert_eq!(
        fs.state.lock().expect("lock").files.get(&plist_path),
        Some(&diverged)
    );
    assert!(fs.exists(&bak_path));
    assert!(fs.exists_str("/home/alice/.config/grein/apple-terminal/grein.terminal"));
    assert!(
        !fs.state
            .lock()
            .expect("lock")
            .commands
            .iter()
            .any(|(prog, args)| prog == "defaults"
                && args.first().map(String::as_str) == Some("import")),
        "defaults import must not run when live plist diverged"
    );

    let fs_clean = MemoryConfigFs::new("/home/alice", OsFamily::MacOs);
    fs_clean
        .state
        .lock()
        .expect("lock")
        .files
        .insert(plist_path.clone(), original.clone());
    AppleTerminalSetupProvider
        .apply_setup(&env, &fs_clean)
        .expect("apply clean");
    let revert = AppleTerminalSetupProvider
        .revert_setup(&env, &fs_clean)
        .expect("revert unmodified");
    assert!(revert.reverted);
    assert_eq!(
        fs_clean.state.lock().expect("lock").files.get(&plist_path),
        Some(&original)
    );
    assert!(!fs_clean.exists(&bak_path));
    assert!(!fs_clean.exists_str("/home/alice/.config/grein/apple-terminal/grein.terminal"));
}

#[test]
fn snippet_write_failure_removes_newly_created_backup() {
    let env = TerminalEnv::default();

    let kitty_fs = MemoryConfigFs::new("/home/alice", OsFamily::Linux);
    kitty_fs.seed("/home/alice/.config/kitty/kitty.conf", "font_size 12\n");
    kitty_fs.seed("/home/alice/.config/kitty/grein.conf", "old_snippet 1\n");
    kitty_fs.state.lock().expect("lock").fail_write_path =
        Some(PathBuf::from("/home/alice/.config/kitty/grein.conf"));
    let err = KittySetupProvider
        .apply_setup(&env, &kitty_fs)
        .expect_err("simulated snippet write failure");
    assert!(matches!(err, TerminalSetupError::Io { .. }));
    assert!(!kitty_fs.exists_str("/home/alice/.config/kitty/grein.conf.grein.bak"));
    assert_eq!(
        kitty_fs
            .read("/home/alice/.config/kitty/grein.conf")
            .as_deref(),
        Some("old_snippet 1\n")
    );

    let apple_fs = MemoryConfigFs::new("/home/alice", OsFamily::MacOs);
    let plist_path = PathBuf::from("/home/alice/Library/Preferences/com.apple.Terminal.plist");
    apple_fs
        .state
        .lock()
        .expect("lock")
        .files
        .insert(plist_path, make_terminal_plist(Some("SFMono")));
    apple_fs.seed(
        "/home/alice/.config/grein/apple-terminal/grein.terminal",
        "<plist>old</plist>\n",
    );
    apple_fs.state.lock().expect("lock").fail_write_path = Some(PathBuf::from(
        "/home/alice/.config/grein/apple-terminal/grein.terminal",
    ));
    let err = AppleTerminalSetupProvider
        .apply_setup(&env, &apple_fs)
        .expect_err("simulated apple snippet write failure");
    assert!(matches!(err, TerminalSetupError::Io { .. }));
    assert!(
        !apple_fs.exists_str("/home/alice/.config/grein/apple-terminal/grein.terminal.grein.bak")
    );
    assert_eq!(
        apple_fs
            .read("/home/alice/.config/grein/apple-terminal/grein.terminal")
            .as_deref(),
        Some("<plist>old</plist>\n")
    );
}

#[test]
fn rollback_restore_failure_preserves_snippet_backup() {
    let env = TerminalEnv::default();
    let fs = MemoryConfigFs::new("/home/alice", OsFamily::Linux);
    fs.seed("/home/alice/.config/kitty/kitty.conf", "font_size 12\n");
    fs.seed("/home/alice/.config/kitty/grein.conf", "old_snippet 1\n");
    {
        let mut state = fs.state.lock().expect("lock");
        state.fail_write_path = Some(PathBuf::from("/home/alice/.config/kitty/kitty.conf"));
        state
            .fail_write_on_attempt
            .insert(PathBuf::from("/home/alice/.config/kitty/grein.conf"), 2);
    }

    let err = KittySetupProvider
        .apply_setup(&env, &fs)
        .expect_err("expected simulated main write failure");
    assert!(matches!(err, TerminalSetupError::Io { .. }));
    assert_eq!(
        fs.read("/home/alice/.config/kitty/grein.conf.grein.bak")
            .as_deref(),
        Some("old_snippet 1\n")
    );
    assert!(!fs.exists_str("/home/alice/.config/kitty/kitty.conf.grein.bak"));
}

#[test]
fn mixed_valid_and_malformed_markers_fail_closed() {
    let begin = "-- BEGIN GREIN TERMINAL CONFIG";
    let end = "-- END GREIN TERMINAL CONFIG";

    let valid_plus_unterminated = format!("a\n{begin}\nx\n{end}\n{begin}\ndangling\n");
    assert!(!has_marked_block(&valid_plus_unterminated, begin, end));

    let valid_plus_stray_end = format!("a\n{begin}\nx\n{end}\n{end}\n");
    assert!(!has_marked_block(&valid_plus_stray_end, begin, end));

    let nested = format!("a\n{begin}\n{begin}\nx\n{end}\n{end}\n");
    assert!(!has_marked_block(&nested, begin, end));

    let stray_end_then_valid = format!("{end}\n{begin}\nx\n{end}\n");
    assert!(!has_marked_block(&stray_end_then_valid, begin, end));

    let env = TerminalEnv::default();

    let wez_fs = MemoryConfigFs::new("/home/alice", OsFamily::Linux);
    let wez_snippet = "/home/alice/.config/wezterm/grein.lua";
    wez_fs.seed(wez_snippet, "-- snippet\n");
    wez_fs.seed("/home/alice/.wezterm.lua", &valid_plus_unterminated);
    assert!(matches!(
        WezTermSetupProvider.detect_status(&env, &wez_fs),
        Err(TerminalSetupError::InvalidConfig { .. })
    ));
    assert!(matches!(
        WezTermSetupProvider.apply_setup(&env, &wez_fs),
        Err(TerminalSetupError::InvalidConfig { .. })
    ));
    assert!(matches!(
        WezTermSetupProvider.revert_setup(&env, &wez_fs),
        Err(TerminalSetupError::InvalidConfig { .. })
    ));

    let z_begin = "// BEGIN GREIN TERMINAL CONFIG";
    let z_end = "// END GREIN TERMINAL CONFIG";
    let zellij_mixed = format!("theme \"nord\"\n{z_begin}\ninside\n{z_end}\n{z_end}\n");
    let zellij_fs = MemoryConfigFs::new("/home/alice", OsFamily::Linux);
    zellij_fs.seed(
        "/home/alice/.config/zellij/grein-snippet.kdl",
        "// snippet\n",
    );
    zellij_fs.seed("/home/alice/.config/zellij/config.kdl", &zellij_mixed);
    assert!(matches!(
        ZellijSetupProvider.detect_status(&env, &zellij_fs),
        Err(TerminalSetupError::InvalidConfig { .. })
    ));
    assert!(matches!(
        ZellijSetupProvider.apply_setup(&env, &zellij_fs),
        Err(TerminalSetupError::InvalidConfig { .. })
    ));
    assert!(matches!(
        ZellijSetupProvider.revert_setup(&env, &zellij_fs),
        Err(TerminalSetupError::InvalidConfig { .. })
    ));
}

#[test]
fn strip_marked_block_preserves_unrelated_eof_blank_line() {
    let path = Path::new("/home/alice/.config/zellij/config.kdl");
    let begin = "BEGIN";
    let end = "END";

    let middle = "line1\n\nBEGIN\nsetting\nEND\n\nline2\n\n";
    assert_eq!(
        strip_marked_block(path, middle, begin, end).expect("strip middle"),
        "line1\n\nline2\n\n"
    );

    let leading = "BEGIN\nsetting\nEND\n\nline2\n\n";
    assert_eq!(
        strip_marked_block(path, leading, begin, end).expect("strip leading"),
        "line2\n\n"
    );
}
