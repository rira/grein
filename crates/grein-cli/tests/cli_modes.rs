use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use assert_cmd::prelude::*;
use predicates::prelude::*;

fn grein_cmd() -> Command {
    if let Ok(bin) = std::env::var("CARGO_BIN_EXE_grein") {
        Command::new(bin)
    } else {
        Command::new(env!("CARGO_BIN_EXE_grein"))
    }
}

fn configure_isolated_xdg_env(cmd: &mut Command, root: &std::path::Path) -> (PathBuf, PathBuf) {
    let xdg_root = root.join("xdg");
    let state_dir = xdg_root.join("state");
    let runtime_dir = xdg_root.join("run");
    let data_dir = xdg_root.join("data");
    let cache_dir = xdg_root.join("cache");
    let config_home = xdg_root.join("config");
    let home_dir = xdg_root.join("home");
    let config_db = xdg_root.join("prefs.db");

    cmd.env("GREIN_STATE_DIR", &state_dir)
        .env("GREIN_RUNTIME_DIR", &runtime_dir)
        .env("GREIN_DATA_DIR", &data_dir)
        .env("GREIN_CACHE_DIR", &cache_dir)
        .env("GREIN_CONFIG_DB", &config_db)
        .env("XDG_STATE_HOME", &state_dir)
        .env("XDG_RUNTIME_DIR", &runtime_dir)
        .env("XDG_DATA_HOME", &data_dir)
        .env("XDG_CACHE_HOME", &cache_dir)
        .env("XDG_CONFIG_HOME", &config_home)
        .env("HOME", &home_dir);

    (state_dir, runtime_dir)
}

struct ProcessGuard(Child);

impl Drop for ProcessGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn unique_temp_dir(label: &str) -> PathBuf {
    let unique_id = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "grein-{}-{}-{}",
        label,
        std::process::id(),
        unique_id
    ));
    std::fs::create_dir_all(&dir).expect("failed to create temp dir");
    dir
}

#[test]
fn test_resolve_state_dir_outside_git_uses_xdg_workspace_dir() {
    let dir = unique_temp_dir("state-nogit");
    let resolved = grein_cli::resolve_state_dir(&dir);
    let expected_key = grein_core::paths::WorkspaceKey::from_anchor(&dir);
    assert_eq!(
        resolved,
        grein_core::paths::state_base_dir()
            .join("workspaces")
            .join(expected_key.dir_name())
    );
    assert!(
        !resolved.starts_with(&dir),
        "state dir outside git must live in XDG state dir, not inside workspace: {}",
        resolved.display()
    );
    assert!(
        !dir.join(".grein").exists(),
        "resolving state dir must not create .grein inside workspace"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn test_default_paths_use_xdg_state_and_runtime_dirs() {
    let cwd = std::env::current_dir().expect("cwd");
    let anchor = grein_cli::daemon::resolve_workspace_anchor(&cwd);
    let expected_key = grein_core::paths::WorkspaceKey::from_anchor(&anchor);

    let db = grein_cli::default_db_path();
    assert_eq!(db, grein_core::paths::global_session_db_path());
    assert_eq!(db.file_name().and_then(|n| n.to_str()), Some("session.db"));
    assert_eq!(
        db.parent(),
        Some(grein_core::paths::state_base_dir().as_path())
    );

    let legacy_db = grein_cli::daemon::resolve_db_path(&cwd);
    assert_eq!(
        legacy_db
            .parent()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str()),
        Some(expected_key.dir_name().as_str())
    );
    assert_eq!(
        legacy_db
            .parent()
            .and_then(|p| p.parent())
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str()),
        Some("workspaces")
    );

    let sock = grein_cli::daemon::default_socket_path();
    assert_eq!(sock, grein_core::paths::global_daemon_socket_path());
    assert_eq!(
        sock.file_name().and_then(|n| n.to_str()),
        Some("daemon.sock")
    );
    assert_eq!(
        sock.parent(),
        Some(grein_core::paths::runtime_base_dir().as_path())
    );

    let legacy_sock = grein_cli::daemon::resolve_socket_path(&cwd);
    assert_eq!(
        legacy_sock.file_name().and_then(|n| n.to_str()),
        Some(format!("{}.sock", expected_key.hash).as_str())
    );
    assert_ne!(sock, PathBuf::from("/tmp/grein.sock"));
}

#[test]
fn test_daemon_json_rpc_round_trip_over_unix_socket() {
    let dir = unique_temp_dir("rpc");
    let socket_path = dir.join("daemon.sock");

    let mut cmd = grein_cmd();
    configure_isolated_xdg_env(&mut cmd, &dir);
    let child = cmd
        .arg("daemon")
        .arg("--socket")
        .arg(&socket_path)
        .current_dir(&dir)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("failed to spawn grein in daemon mode");
    let _guard = ProcessGuard(child);

    let start = Instant::now();
    let mut stream = loop {
        match UnixStream::connect(&socket_path) {
            Ok(s) => break s,
            Err(e) => {
                assert!(
                    start.elapsed() < Duration::from_secs(5),
                    "daemon did not accept connections: {e}"
                );
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    };
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .expect("failed to set read timeout");

    let mut reader = BufReader::new(stream.try_clone().expect("failed to clone stream"));

    let mut call = |id: u64, method: &str| -> serde_json::Value {
        let request = serde_json::json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": {}
        });
        stream
            .write_all(format!("{request}\n").as_bytes())
            .expect("failed to write request");
        let mut line = String::new();
        reader
            .read_line(&mut line)
            .expect("failed to read response");
        serde_json::from_str(line.trim()).expect("response must be valid JSON")
    };

    let ping = call(1, "session.ping");
    assert_eq!(ping["jsonrpc"], "2.0");
    assert_eq!(ping["id"], 1);
    assert!(
        ping.get("result").is_some(),
        "ping must return result: {ping}"
    );

    let threads = call(2, "session.list_threads");
    assert_eq!(threads["jsonrpc"], "2.0");
    assert_eq!(threads["id"], 2);
    assert!(
        threads.get("result").is_some(),
        "list_threads must return result: {threads}"
    );

    assert!(
        dir.join("session.db").exists(),
        "daemon must persist to an on-disk session.db next to the socket"
    );
    assert!(
        !dir.join(".grein").exists(),
        "daemon must not create .grein inside workspace dir"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn test_cli_help_displays_subcommands() {
    let temp = tempfile::tempdir().expect("tempdir");
    let mut cmd = grein_cmd();
    configure_isolated_xdg_env(&mut cmd, temp.path());
    let output = cmd
        .arg("--help")
        .output()
        .expect("failed to execute grein --help");

    assert!(
        output.status.success(),
        "grein --help must exit successfully"
    );
    let stdout = String::from_utf8_lossy(&output.stdout);

    assert!(
        stdout.contains("--menu"),
        "Help output must list --menu flag: {stdout}"
    );
    assert!(
        stdout.contains("--sandbox"),
        "Help output must list --sandbox flag: {stdout}"
    );
    assert!(
        stdout.contains("daemon") || stdout.contains("Daemon"),
        "Help output must list daemon mode: {stdout}"
    );
    assert!(
        stdout.contains("attach") || stdout.contains("Attach"),
        "Help output must list attach mode: {stdout}"
    );
}

#[test]
fn test_cli_version_output() {
    let temp = tempfile::tempdir().expect("tempdir");
    let mut cmd = grein_cmd();
    configure_isolated_xdg_env(&mut cmd, temp.path());
    let output = cmd
        .arg("--version")
        .output()
        .expect("failed to execute grein --version");

    assert!(
        output.status.success(),
        "grein --version must exit successfully"
    );
    let stdout = String::from_utf8_lossy(&output.stdout);

    assert!(
        stdout.contains("grein") || stdout.contains(env!("CARGO_PKG_VERSION")),
        "Version output must contain binary name or package version: {stdout}"
    );
}

#[test]
fn test_daemon_mode_binds_socket_cleanly() {
    let xdg_temp = tempfile::tempdir().expect("tempdir");
    let temp_dir = std::env::temp_dir();
    let unique_id = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let socket_path: PathBuf = temp_dir.join(format!(
        "grein-test-{}-{}.sock",
        std::process::id(),
        unique_id
    ));

    if socket_path.exists() {
        let _ = std::fs::remove_file(&socket_path);
    }

    let mut cmd = grein_cmd();
    configure_isolated_xdg_env(&mut cmd, xdg_temp.path());
    let child = cmd
        .arg("daemon")
        .arg("--socket")
        .arg(&socket_path)
        .current_dir(xdg_temp.path())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("failed to spawn grein in daemon mode");

    let mut guard = ProcessGuard(child);

    let start = Instant::now();
    let timeout = Duration::from_secs(5);
    let mut bound = false;

    while start.elapsed() < timeout {
        if socket_path.exists() {
            match UnixStream::connect(&socket_path) {
                Ok(_) => {
                    bound = true;
                    break;
                }
                Err(_) => {
                    // Socket file created but listener not yet fully accepting
                    std::thread::sleep(Duration::from_millis(50));
                }
            }
        } else {
            if let Ok(Some(status)) = guard.0.try_wait() {
                let mut stderr = String::new();
                if let Some(mut err) = guard.0.stderr.take() {
                    let _ = err.read_to_string(&mut stderr);
                }
                panic!("Daemon process exited prematurely with status {status}: {stderr}");
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    assert!(
        bound,
        "Daemon must bind and accept connections on the specified socket within {:?}: {}",
        timeout,
        socket_path.display()
    );
    assert!(!xdg_temp.path().join(".grein").exists());

    // Clean up socket file
    let _ = std::fs::remove_file(&socket_path);
}

#[test]
fn test_headless_threads_json_subcommand() {
    let temp_dir = tempfile::tempdir().expect("failed to create temp dir");
    let ws_dir = temp_dir.path().join("ws");
    std::fs::create_dir_all(&ws_dir).expect("mkdir ws");
    let db_path = temp_dir.path().join("session.db");

    let mut cmd = grein_cmd();
    configure_isolated_xdg_env(&mut cmd, temp_dir.path());
    let assert = cmd
        .arg("threads")
        .arg("--json")
        .arg("--db")
        .arg(&db_path)
        .current_dir(&ws_dir)
        .assert()
        .success()
        .stdout(predicate::str::is_empty().not());

    let stdout =
        String::from_utf8(assert.get_output().stdout.clone()).expect("stdout must be valid utf8");
    let json_val: serde_json::Value =
        serde_json::from_str(&stdout).expect("output must be valid JSON");
    assert!(
        json_val.is_array() || json_val.is_object(),
        "threads output must be JSON array or object: {stdout}"
    );
    assert!(!ws_dir.join(".grein").exists());
}

#[test]
fn test_headless_status_json_subcommand() {
    let temp_dir = tempfile::tempdir().expect("failed to create temp dir");
    let ws_dir = temp_dir.path().join("ws");
    std::fs::create_dir_all(&ws_dir).expect("mkdir ws");

    let mut cmd = grein_cmd();
    let (state_base, runtime_base) = configure_isolated_xdg_env(&mut cmd, temp_dir.path());
    let assert = cmd
        .arg("status")
        .arg("--json")
        .current_dir(&ws_dir)
        .assert()
        .success()
        .stdout(predicate::str::is_empty().not());

    let stdout =
        String::from_utf8(assert.get_output().stdout.clone()).expect("stdout must be valid utf8");
    let json_val: serde_json::Value =
        serde_json::from_str(&stdout).expect("output must be valid JSON");
    assert!(
        json_val.is_object(),
        "status output must be a JSON object: {stdout}"
    );
    let expected_state = state_base.clone();
    let expected_db = state_base.join("session.db");
    let expected_sock = grein_core::paths::global_daemon_socket_path_with_base(&runtime_base);
    assert_eq!(
        json_val["state_dir"].as_str(),
        Some(expected_state.to_string_lossy().as_ref())
    );
    assert_eq!(
        json_val["db_path"].as_str(),
        Some(expected_db.to_string_lossy().as_ref())
    );
    assert_eq!(
        json_val["socket_path"].as_str(),
        Some(expected_sock.to_string_lossy().as_ref())
    );
    assert!(!ws_dir.join(".grein").exists());
}

#[test]
fn test_headless_agents_json_subcommand() {
    let temp_dir = tempfile::tempdir().expect("failed to create temp dir");
    let ws_dir = temp_dir.path().join("ws");
    std::fs::create_dir_all(&ws_dir).expect("mkdir ws");
    let config_path = temp_dir.path().join("grein.toml");
    std::fs::write(&config_path, "").expect("failed to write empty config");

    let mut cmd = grein_cmd();
    configure_isolated_xdg_env(&mut cmd, temp_dir.path());
    let assert = cmd
        .arg("agents")
        .arg("--json")
        .arg("--config")
        .arg(&config_path)
        .current_dir(&ws_dir)
        .assert()
        .success()
        .stdout(predicate::str::is_empty().not());

    let stdout =
        String::from_utf8(assert.get_output().stdout.clone()).expect("stdout must be valid utf8");
    let json_val: serde_json::Value =
        serde_json::from_str(&stdout).expect("output must be valid JSON");
    assert!(
        json_val.is_array() || json_val.is_object(),
        "agents output must be JSON array or object: {stdout}"
    );
    assert!(!ws_dir.join(".grein").exists());
}

#[test]
fn test_doctor_json_subcommand() {
    let temp_dir = tempfile::tempdir().expect("tempdir");
    let ws_dir = temp_dir.path().join("ws");
    std::fs::create_dir_all(&ws_dir).expect("mkdir ws");
    let prefs_db = temp_dir.path().join("prefs.db");

    let mut cmd = grein_cmd();
    let (state_base, runtime_base) = configure_isolated_xdg_env(&mut cmd, temp_dir.path());
    let assert = cmd
        .args(["doctor", "--json"])
        .env("GREIN_CONFIG_DB", &prefs_db)
        .current_dir(&ws_dir)
        .assert()
        .success();

    let stdout =
        String::from_utf8(assert.get_output().stdout.clone()).expect("stdout must be valid utf8");
    let report: serde_json::Value =
        serde_json::from_str(&stdout).expect("doctor --json output must be valid JSON");
    assert_eq!(report["ok"], true);
    let checks = report["checks"].as_array().expect("checks array");
    let names: Vec<&str> = checks.iter().filter_map(|c| c["name"].as_str()).collect();
    for expected in [
        "git",
        "shell",
        "acp_agents",
        "terminal_env",
        "workspace_state",
        "preferences_db",
    ] {
        assert!(
            names.contains(&expected),
            "missing doctor check {expected}: {names:?}"
        );
    }
    let git_check = checks
        .iter()
        .find(|c| c["name"] == "git")
        .expect("git check");
    assert_eq!(git_check["status"], "ok");
    let ws_check = checks
        .iter()
        .find(|c| c["name"] == "workspace_state")
        .expect("workspace_state check");
    let ws_detail = ws_check["detail"].as_str().expect("detail");
    let expected_state = state_base.clone();
    let expected_db = state_base.join("session.db");
    let expected_sock = grein_core::paths::global_daemon_socket_path_with_base(&runtime_base);
    assert!(
        ws_detail.contains(&expected_state.display().to_string()),
        "{ws_detail}"
    );
    assert!(
        ws_detail.contains(&expected_db.display().to_string()),
        "{ws_detail}"
    );
    assert!(
        ws_detail.contains(&expected_sock.display().to_string()),
        "{ws_detail}"
    );
    assert!(
        !prefs_db.exists(),
        "doctor must not eagerly create prefs.db when absent"
    );
    assert!(!ws_dir.join(".grein").exists());
}

#[test]
fn test_settings_export_import_toml_json_only_null_replace_and_stdio() {
    let temp_dir = tempfile::tempdir().expect("tempdir");
    let prefs_db = temp_dir.path().join("prefs.db");
    let initial_toml = temp_dir.path().join("initial.toml");
    std::fs::write(
        &initial_toml,
        "[theme]\nname = \"nord\"\naccent = \"#112233\"\n[keybinding]\nquit = \"q\"\n[ui]\nsidebar_width = \"30\"\n",
    )
    .expect("write initial toml");

    let run_grein = || {
        let mut cmd = grein_cmd();
        configure_isolated_xdg_env(&mut cmd, temp_dir.path());
        cmd.env("GREIN_CONFIG_DB", &prefs_db);
        cmd
    };

    run_grein()
        .args(["settings", "import"])
        .arg(&initial_toml)
        .assert()
        .success();

    // Auto-detect JSON export from file extension and filter --only theme.
    let theme_json = temp_dir.path().join("theme_only.json");
    run_grein()
        .args(["settings", "export"])
        .arg(&theme_json)
        .args(["--only", "theme"])
        .assert()
        .success();
    let exported_json: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&theme_json).expect("read exported json"))
            .expect("parse exported json");
    assert_eq!(exported_json["preferences"]["theme"]["name"], "nord");
    assert_eq!(exported_json["preferences"]["theme"]["accent"], "#112233");
    assert!(exported_json["preferences"].get("keybinding").is_none());
    assert!(exported_json["preferences"].get("ui").is_none());

    // Export --only keybinding to stdout.
    let kb_assert = run_grein()
        .args([
            "settings",
            "export",
            "-",
            "--format",
            "toml",
            "--only",
            "keybinding",
        ])
        .assert()
        .success();
    let kb_toml = String::from_utf8(kb_assert.get_output().stdout.clone()).expect("utf8");
    assert!(kb_toml.contains("[keybinding]"));
    assert!(kb_toml.contains("quit = \"q\""));
    assert!(!kb_toml.contains("[theme]"));

    // Import JSON via stdin ('-') resetting accent to null while leaving keybinding/ui untouched.
    let mut child = run_grein()
        .args(["settings", "import", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn settings import stdin");
    {
        let stdin = child.stdin.as_mut().expect("stdin");
        stdin
            .write_all(br#"{"version":1,"preferences":{"theme":{"accent":null}}}"#)
            .expect("write stdin");
    }
    let out = child.wait_with_output().expect("wait import");
    assert!(out.status.success());

    let full_assert = run_grein()
        .args(["settings", "export", "--format", "json"])
        .assert()
        .success();
    let full_json: serde_json::Value =
        serde_json::from_slice(&full_assert.get_output().stdout).expect("parse full json");
    assert_eq!(full_json["preferences"]["theme"]["name"], "nord");
    assert!(full_json["preferences"]["theme"].get("accent").is_none());
    assert_eq!(full_json["preferences"]["keybinding"]["quit"], "q");
    assert_eq!(full_json["preferences"]["ui"]["sidebar_width"], "30");

    // Scoped --only ui --replace replaces only ui section.
    let ui_toml = temp_dir.path().join("ui.toml");
    std::fs::write(
        &ui_toml,
        "[theme]\nname = \"ignored\"\n[ui]\ncompact = \"true\"\n",
    )
    .expect("write ui.toml");
    run_grein()
        .args(["settings", "import"])
        .arg(&ui_toml)
        .args(["--only", "ui", "--replace"])
        .assert()
        .success();

    let after_ui_assert = run_grein()
        .args(["settings", "export", "--format", "json"])
        .assert()
        .success();
    let after_ui: serde_json::Value =
        serde_json::from_slice(&after_ui_assert.get_output().stdout).expect("parse json");
    assert_eq!(after_ui["preferences"]["theme"]["name"], "nord");
    assert_eq!(after_ui["preferences"]["keybinding"]["quit"], "q");
    assert!(after_ui["preferences"]["ui"].get("sidebar_width").is_none());
    assert_eq!(after_ui["preferences"]["ui"]["compact"], "true");

    // Global --replace resets all previous sections.
    let mut replace_child = run_grein()
        .args(["settings", "import", "-", "--replace"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn global replace");
    {
        let stdin = replace_child.stdin.as_mut().expect("stdin");
        stdin
            .write_all(b"[ui]\ncompact = \"false\"\n")
            .expect("write stdin");
    }
    let rep_out = replace_child.wait_with_output().expect("wait replace");
    assert!(rep_out.status.success());

    let final_assert = run_grein()
        .args(["settings", "export", "--format", "json"])
        .assert()
        .success();
    let final_json: serde_json::Value =
        serde_json::from_slice(&final_assert.get_output().stdout).expect("parse json");
    assert!(final_json["preferences"].get("theme").is_none());
    assert!(final_json["preferences"].get("keybinding").is_none());
    assert_eq!(final_json["preferences"]["ui"]["compact"], "false");
    assert!(!temp_dir.path().join(".grein").exists());
}

#[test]
fn test_theme_export_import_preserves_keybindings_and_ui() {
    let temp_dir = tempfile::tempdir().expect("tempdir");
    let prefs_db = temp_dir.path().join("prefs.db");

    let run_grein = || {
        let mut cmd = grein_cmd();
        configure_isolated_xdg_env(&mut cmd, temp_dir.path());
        cmd.env("GREIN_CONFIG_DB", &prefs_db);
        cmd
    };

    let seed_toml = temp_dir.path().join("seed.toml");
    std::fs::write(
        &seed_toml,
        "[theme]\nname = \"nord\"\naccent = \"#fabd2f\"\n[keybinding]\nquit = \"q\"\n[ui]\nsidebar_width = \"40\"\n",
    )
    .expect("write seed");
    run_grein()
        .args(["settings", "import"])
        .arg(&seed_toml)
        .assert()
        .success();

    let exported_theme_file = temp_dir.path().join("my_theme.json");
    run_grein()
        .args(["theme", "export"])
        .arg(&exported_theme_file)
        .assert()
        .success();
    let theme_json: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(&exported_theme_file).expect("read theme json"),
    )
    .expect("parse theme json");
    assert_eq!(theme_json["preferences"]["theme"]["name"], "nord");
    assert_eq!(theme_json["preferences"]["theme"]["accent"], "#fabd2f");
    assert!(theme_json["preferences"]["theme"].get("bg").is_some());

    // Colleague theme file (including unrelated sections must NOT modify keybinding or ui).
    let mut child = run_grein()
        .args(["theme", "import", "-", "--replace"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn theme import");
    {
        let stdin = child.stdin.as_mut().expect("stdin");
        stdin
            .write_all(
                b"[theme]\nname = \"catppuccin-mocha\"\naccent = \"#ff5599\"\n[ui]\nsidebar_width = \"999\"\n",
            )
            .expect("write colleague theme");
    }
    let out = child.wait_with_output().expect("wait theme import");
    assert!(out.status.success());

    let exported_all = run_grein()
        .args(["settings", "export", "--format", "json"])
        .assert()
        .success();
    let all_json: serde_json::Value =
        serde_json::from_slice(&exported_all.get_output().stdout).expect("parse all json");
    assert_eq!(all_json["preferences"]["theme"]["name"], "catppuccin-mocha");
    assert_eq!(all_json["preferences"]["theme"]["accent"], "#ff5599");
    assert_eq!(all_json["preferences"]["keybinding"]["quit"], "q");
    assert_eq!(all_json["preferences"]["ui"]["sidebar_width"], "40");
    assert!(!temp_dir.path().join(".grein").exists());
}
