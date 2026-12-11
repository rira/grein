use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use grein_tui::terminal::{TerminalEnv, TerminalKind};

use crate::terminal::host::TerminalSetupHost;
use crate::terminal::port::{ConfigFsPort, OsFamily, TerminalSetupError, TerminalSetupProvider};
use crate::terminal::providers::{
    default_providers, AlacrittySetupProvider, KittySetupProvider, WezTermSetupProvider,
};

#[derive(Default)]
struct MemoryFsState {
    files: HashMap<PathBuf, Vec<u8>>,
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
        self.state
            .lock()
            .expect("lock")
            .files
            .insert(path.to_path_buf(), bytes.to_vec());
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

    fn run_command(&self, _program: &str, _args: &[&str]) -> Result<String, TerminalSetupError> {
        Ok(String::new())
    }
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

    AlacrittySetupProvider.apply_setup(&env, &fs).expect("apply");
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
    let edited = current.replacen(
        "return config",
        "config.font_size = 16\nreturn config",
        1,
    );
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
    assert_eq!(fs.read("/home/alice/.wezterm.lua").as_deref(), Some(original));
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
    assert_eq!(host.active_terminal(&zellij_over_kitty), TerminalKind::Zellij);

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
    assert_eq!(host.active_terminal(&alacritty_term), TerminalKind::Alacritty);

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
    assert_eq!(host.active_terminal(&tmux_over_zellij_tp), TerminalKind::Tmux);
}
