use super::*;
use crate::args::{
    AttachArgs, Command, DaemonArgs, SettingsCommand, SettingsExportArgs, StatusArgs, ThreadsArgs,
};
use crate::doctor::collect_doctor_report_with;
use crate::engine::{AgentTurnPort, ThreadUseCasePort, UnixSocketEngineClient};
use crate::headless::{collect_status_output_with, collect_threads_output_with};
use crate::settings_cmd::handle_settings_with;
use crate::standalone::spawn_standalone_pair_with_engine;
use session_runner::{resolve_daemon_paths, run_daemon_session};

#[tokio::test]
async fn bootstrap_composes_registry_dependencies_and_command_adapters() {
    let temp = tempfile::tempdir().expect("tempdir");
    let prefs_db = temp.path().join("prefs.db");
    let db_path = temp.path().join("session.db");
    let bin_dir = temp.path().join("bin");
    std::fs::create_dir_all(&bin_dir).expect("mkdir bin");
    let fake_agy = bin_dir.join("agy");
    #[cfg(unix)]
    crate::test_env::write_executable_script(&fake_agy, "#!/bin/sh\n");
    #[cfg(not(unix))]
    std::fs::write(&fake_agy, "#!/bin/sh\n").expect("write fake agy");

    let config = BootstrapConfig {
        cwd: temp.path().to_path_buf(),
        search_path: Some(bin_dir.to_string_lossy().into_owned()),
        acp_config_path: None,
        agent_bin_env: None,
        agent_args_env: None,
        agent_auth_env: None,
        prefs_db_path: Some(prefs_db.clone()),
        state_dir: temp.path().join("state"),
        default_db_path: db_path.clone(),
        default_socket_path: temp.path().join("daemon.sock"),
        initial_mode: InitialSessionMode::Terminal,
        sandbox: false,
        profile_name: None,
        worktrees_base_dir: None,
        shadow_base_dir: None,
    };

    let registry = build_registry(&config).expect("build_registry");
    assert!(registry.plugin_ids().contains(&"agent.agy"));
    assert!(registry.plugin_ids().contains(&"agent.claude"));
    assert!(registry.plugin_ids().contains(&"workspace.git_worktree"));
    assert!(registry.plugin_ids().contains(&"workspace.shadow_copy"));
    assert_eq!(
        registry
            .select_workspace_plugin(&config.cwd)
            .map(|p| p.isolation_mode()),
        Some("shadow_copy")
    );
    assert_eq!(
        registry.active_agent().map(|p| p.kind()),
        Some(AcpAgentKind::Agy)
    );

    registry.start_all().await.expect("start_all");

    let engine = Arc::new(build_engine_for_db(&db_path, &config, &registry).expect("engine"));
    engine.ensure_main_thread().await.expect("ensure main");

    let headless_deps = build_headless_deps(&config, &registry);
    let threads = collect_threads_output_with(
        &ThreadsArgs {
            json: true,
            db: Some(db_path.clone()),
        },
        &headless_deps,
    )
    .await
    .expect("threads");
    assert_eq!(threads.len(), 2);
    let status = collect_status_output_with(
        &StatusArgs {
            json: true,
            socket: None,
            db: Some(db_path.clone()),
        },
        &headless_deps,
    )
    .await;
    assert_eq!(status.thread_count, 2);

    let doctor_deps = build_doctor_deps(&config, &registry);
    let report = collect_doctor_report_with(&doctor_deps);
    assert!(report
        .checks
        .iter()
        .any(|c| c.name == "acp_agents" && c.detail.contains("agy")));

    let settings_deps = build_settings_deps(&config, true).expect("settings deps");
    handle_settings_with(
        &crate::args::SettingsArgs {
            command: SettingsCommand::Export(SettingsExportArgs::default()),
        },
        &settings_deps,
    )
    .expect("settings export");

    let standalone_engine = build_in_memory_engine(&config, &registry).expect("in_memory");
    let (mut client, shutdown_tx, handle) = spawn_standalone_pair_with_engine(standalone_engine);
    client.ping().await.expect("standalone ping");
    let _ = shutdown_tx.send(());
    handle.await.unwrap().expect("standalone exit");

    registry.shutdown_all().await.expect("shutdown_all");
}

#[test]
fn resolve_daemon_paths_decouples_defaults_and_preserves_explicit_socket_isolation() {
    let temp = tempfile::tempdir().expect("tempdir");
    let default_db = temp.path().join("xdg-state/session.db");
    let default_socket = temp.path().join("xdg-runtime/daemon.sock");
    let config = BootstrapConfig {
        cwd: temp.path().to_path_buf(),
        search_path: None,
        acp_config_path: None,
        agent_bin_env: None,
        agent_args_env: None,
        agent_auth_env: None,
        prefs_db_path: None,
        state_dir: temp.path().join("xdg-state"),
        default_db_path: default_db.clone(),
        default_socket_path: default_socket.clone(),
        initial_mode: InitialSessionMode::Terminal,
        sandbox: false,
        profile_name: None,
        worktrees_base_dir: None,
        shadow_base_dir: None,
    };

    assert_eq!(
        resolve_daemon_paths(None, None, &config),
        (default_socket.clone(), default_db)
    );

    let explicit_sock = temp.path().join("custom/daemon.sock");
    assert_eq!(
        resolve_daemon_paths(Some(explicit_sock.clone()), None, &config),
        (explicit_sock.clone(), temp.path().join("custom/session.db"))
    );

    let explicit_db = temp.path().join("custom/override.db");
    assert_eq!(
        resolve_daemon_paths(
            Some(explicit_sock.clone()),
            Some(explicit_db.clone()),
            &config
        ),
        (explicit_sock, explicit_db.clone())
    );
    assert_eq!(
        resolve_daemon_paths(None, Some(explicit_db.clone()), &config),
        (default_socket, explicit_db)
    );
}

#[tokio::test]
async fn sandbox_rejects_daemon_and_attach_subcommands() {
    let temp = tempfile::tempdir().expect("tempdir");
    let mut config = BootstrapConfig::from_env(InitialSessionMode::Terminal);
    config.cwd = temp.path().to_path_buf();
    config.state_dir = temp.path().join("state");
    config.default_db_path = config.state_dir.join("session.db");
    config.default_socket_path = temp.path().join("daemon.sock");
    config.sandbox = true;

    let registry = build_registry(&config).expect("registry");
    let prefs: Arc<dyn PreferenceRepository> =
        Arc::new(UserPrefsStore::in_memory().expect("in_memory prefs"));

    let daemon_err = dispatch_cli(
        Some(Command::Daemon(DaemonArgs::default())),
        &config,
        &registry,
        Arc::clone(&prefs),
    )
    .await
    .expect_err("sandbox daemon must fail");
    assert!(daemon_err.to_string().contains("--sandbox"));

    let attach_err = dispatch_cli(
        Some(Command::Attach(AttachArgs::default())),
        &config,
        &registry,
        prefs,
    )
    .await
    .expect_err("sandbox attach must fail");
    assert!(attach_err.to_string().contains("--sandbox"));
}

#[test]
fn bootstrap_config_from_env_uses_global_paths() {
    let temp = tempfile::tempdir().expect("tempdir");
    let _xdg = crate::test_env::isolate_xdg_blocking(temp.path());

    let config = BootstrapConfig::from_env(InitialSessionMode::Terminal);
    assert_eq!(config.state_dir, grein_core::paths::global_state_dir());
    assert_eq!(
        config.default_db_path,
        grein_core::paths::global_session_db_path()
    );
    assert_eq!(
        config.default_socket_path,
        grein_core::paths::global_daemon_socket_path()
    );
    assert!(!config.sandbox);
}

#[tokio::test]
async fn standalone_and_daemon_sessions_await_engine_shutdown_on_exit() {
    use grein_tui::engine_port::TuiEnginePort;

    let temp = tempfile::tempdir().expect("tempdir");
    let marker_standalone = temp.path().join("acp_stopped_standalone.txt");
    let marker_daemon = temp.path().join("acp_stopped_daemon.txt");

    let write_acp_script = |script_path: &Path, marker: &Path| {
        let script = format!(
            r#"#!/bin/sh
while IFS= read -r line; do
    rest=${{line#*\"id\":}}; id=${{rest%%,*}}; id=${{id%%\}}*}}
    case "$line" in
        *'"method":"initialize"'*)
            printf '{{"jsonrpc":"2.0","id":%s,"result":{{"protocolVersion":1,"agentInfo":{{"name":"spy","version":"1.0"}},"authMethods":[],"agentCapabilities":{{}}}}}}\n' "$id"
            ;;
        *'"method":"session/new"'*)
            printf '{{"jsonrpc":"2.0","id":%s,"result":{{"sessionId":"sess-spy"}}}}\n' "$id"
            ;;
        *'"method":"session/prompt"'*)
            printf '{{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"sess-spy","update":{{"sessionUpdate":"agent_message_chunk","content":{{"type":"text","text":"ok"}}}}}}}}\n'
            printf '{{"jsonrpc":"2.0","id":%s,"result":{{"stopReason":"end_turn"}}}}\n' "$id"
            ;;
    esac
done
printf "EOF\n" > "{}"
"#,
            marker.display()
        );
        crate::test_env::write_executable_script(script_path, &script);
    };

    let script_standalone = temp.path().join("acp_standalone.sh");
    let script_daemon = temp.path().join("acp_daemon.sh");
    write_acp_script(&script_standalone, &marker_standalone);
    write_acp_script(&script_daemon, &marker_daemon);

    let config_standalone = BootstrapConfig {
        cwd: temp.path().to_path_buf(),
        search_path: None,
        acp_config_path: None,
        agent_bin_env: Some(script_standalone.to_string_lossy().into_owned()),
        agent_args_env: None,
        agent_auth_env: None,
        prefs_db_path: None,
        state_dir: temp.path().join("state_s"),
        default_db_path: temp.path().join("standalone.db"),
        default_socket_path: temp.path().join("standalone.sock"),
        initial_mode: InitialSessionMode::Agent,
        sandbox: false,
        profile_name: None,
        worktrees_base_dir: None,
        shadow_base_dir: None,
    };
    let registry_s = build_registry(&config_standalone).expect("registry standalone");
    registry_s.start_all().await.expect("start_all");

    let retained = Arc::new(std::sync::Mutex::new(None));
    let retained_clone = Arc::clone(&retained);
    let run_res = run_standalone_tui_session(&config_standalone, &registry_s, |port| async move {
        let session = port.hydrate_session().await?;
        port.send_turn(&session.active_thread_id, "hello").await?;
        *retained_clone.lock().unwrap() = Some(port);
        Err(std::io::Error::other("simulated tui exit").into())
    })
    .await;
    assert!(run_res.is_err());
    assert!(
        marker_standalone.exists(),
        "standalone exit must await engine.shutdown() even when Arc<EngineClientPort> is retained or runner errors"
    );
    drop(retained);
    registry_s.shutdown_all().await.expect("shutdown_all");

    let sock_path = temp.path().join("daemon_shutdown.sock");
    let config_daemon = BootstrapConfig {
        cwd: temp.path().to_path_buf(),
        search_path: None,
        acp_config_path: None,
        agent_bin_env: Some(script_daemon.to_string_lossy().into_owned()),
        agent_args_env: None,
        agent_auth_env: None,
        prefs_db_path: None,
        state_dir: temp.path().join("state_d"),
        default_db_path: temp.path().join("daemon.db"),
        default_socket_path: sock_path.clone(),
        initial_mode: InitialSessionMode::Agent,
        sandbox: false,
        profile_name: None,
        worktrees_base_dir: None,
        shadow_base_dir: None,
    };
    let registry_d = Arc::new(build_registry(&config_daemon).expect("registry daemon"));
    registry_d.start_all().await.expect("start_all");

    let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel::<()>();
    let sock_for_task = sock_path.clone();
    let cfg_for_task = config_daemon.clone();
    let reg_for_task = Arc::clone(&registry_d);
    let daemon_handle = tokio::spawn(async move {
        run_daemon_session(
            Some(sock_for_task),
            &cfg_for_task,
            &reg_for_task,
            async move {
                let _ = shutdown_rx.await;
            },
        )
        .await
    });

    for _ in 0..50 {
        if sock_path.exists() && tokio::net::UnixStream::connect(&sock_path).await.is_ok() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let client = UnixSocketEngineClient::connect(&sock_path)
        .await
        .expect("connect");
    let main = client.ensure_main_thread().await.expect("ensure main");
    client
        .send_turn_for_thread(&main.thread_id, "hello daemon")
        .await
        .expect("send turn");

    let _ = shutdown_tx.send(());
    daemon_handle.await.expect("join").expect("daemon exit");
    assert!(
        marker_daemon.exists(),
        "daemon exit must await engine.shutdown() before returning"
    );
    registry_d.shutdown_all().await.expect("shutdown_all");
}

#[tokio::test]
async fn explicit_profile_error_propagates_in_standalone_and_attached_sessions() {
    let temp = tempfile::tempdir().expect("tempdir");
    let config = BootstrapConfig {
        cwd: temp.path().to_path_buf(),
        search_path: None,
        acp_config_path: None,
        agent_bin_env: None,
        agent_args_env: None,
        agent_auth_env: None,
        prefs_db_path: Some(temp.path().join("prefs.db")),
        state_dir: temp.path().join("state"),
        default_db_path: temp.path().join("session.db"),
        default_socket_path: temp.path().join("daemon.sock"),
        initial_mode: InitialSessionMode::Terminal,
        sandbox: true,
        profile_name: Some("missing-profile".to_string()),
        worktrees_base_dir: None,
        shadow_base_dir: None,
    };
    let registry = build_registry(&config).expect("registry");

    let err = run_standalone_tui_session(&config, &registry, |_port| async move {
        panic!("runner must not execute when explicit profile fails")
    })
    .await
    .expect_err("explicit unknown profile must fail standalone startup");
    assert!(
        err.to_string().contains("missing-profile"),
        "expected missing-profile error, got: {err}"
    );

    let sock_path = temp.path().join("attached_profile_err.sock");
    let engine = Arc::new(
        build_engine_for_db(&temp.path().join("daemon.db"), &config, &registry)
            .expect("build engine"),
    );
    let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel::<()>();
    let sock_clone = sock_path.clone();
    let daemon_handle = tokio::spawn(async move {
        crate::daemon::run_daemon_with_engine_until(
            sock_clone,
            engine,
            async move {
                let _ = shutdown_rx.await;
            },
            || async {},
        )
        .await
    });
    for _ in 0..50 {
        if sock_path.exists() && tokio::net::UnixStream::connect(&sock_path).await.is_ok() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }

    let prefs: Arc<dyn PreferenceRepository> =
        Arc::new(UserPrefsStore::in_memory().expect("in_memory prefs"));
    let attached_err = session_runner::run_attached_tui_session(&sock_path, &config, prefs)
        .await
        .expect_err("explicit unknown profile must fail attached startup");
    assert!(
        attached_err.to_string().contains("missing-profile"),
        "expected missing-profile error from attached session, got: {attached_err}"
    );

    let _ = shutdown_tx.send(());
    daemon_handle.await.expect("join").expect("daemon exit");
}

#[tokio::test]
async fn sandbox_isolates_worktrees_shadow_prefs_and_rejects_terminal_mutations() {
    use crate::args::{TerminalArgs, TerminalCommand, TerminalSetupArgs};
    use crate::doctor::collect_doctor_report_with;
    use std::process::Command as StdCommand;

    let temp = tempfile::tempdir().expect("tempdir");
    let _xdg = crate::test_env::isolate_xdg(temp.path()).await;
    let real_prefs_db = temp.path().join("real-prefs.db");
    {
        let store = UserPrefsStore::open(&real_prefs_db).expect("open real prefs");
        store.set_theme("nord").expect("set theme");
    }
    let mtime_before = std::fs::metadata(&real_prefs_db)
        .expect("meta")
        .modified()
        .expect("mtime");

    let sandbox_dir = temp.path().join("sandbox");
    let wt_base = sandbox_dir.join("worktrees");
    let shadow_base = sandbox_dir.join("shadow");
    std::fs::create_dir_all(&wt_base).expect("mkdir wt");
    std::fs::create_dir_all(&shadow_base).expect("mkdir shadow");

    let git_repo = temp.path().join("git-repo");
    std::fs::create_dir_all(&git_repo).expect("mkdir repo");
    let run_git = |args: &[&str]| {
        let status = StdCommand::new("git")
            .args(args)
            .current_dir(&git_repo)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            .status()
            .expect("git");
        assert!(status.success(), "git failed: {args:?}");
    };
    run_git(&["init"]);
    run_git(&["config", "user.name", "Test"]);
    run_git(&["config", "user.email", "test@grein.local"]);
    std::fs::write(git_repo.join("README.md"), "seed\n").expect("write");
    run_git(&["add", "."]);
    run_git(&["commit", "-m", "init"]);

    let plain_dir = temp.path().join("plain-dir");
    std::fs::create_dir_all(&plain_dir).expect("mkdir plain");
    std::fs::write(plain_dir.join("note.txt"), "hello\n").expect("write note");

    let mut config = BootstrapConfig::from_env(InitialSessionMode::Terminal);
    config.cwd = git_repo.clone();
    config.prefs_db_path = Some(real_prefs_db.clone());
    config.state_dir = sandbox_dir.join("state");
    config.default_db_path = config.state_dir.join("session.db");
    config.default_socket_path = sandbox_dir.join("daemon.sock");
    config.sandbox = true;
    config.worktrees_base_dir = Some(wt_base.clone());
    config.shadow_base_dir = Some(shadow_base.clone());

    let registry = build_registry(&config).expect("registry");
    let isolator = registry
        .select_workspace_plugin(&git_repo)
        .expect("git plugin")
        .workspace_isolator();
    let wt_path = isolator
        .open_thread_worktree(&git_repo, "sb-git-1", None)
        .expect("open sandbox git worktree");
    assert!(
        wt_path.starts_with(std::fs::canonicalize(&wt_base).unwrap_or(wt_base.clone())),
        "sandbox git worktree {} must live inside {}",
        wt_path.display(),
        wt_base.display()
    );
    assert!(
        !grein_core::paths::worktrees_base_dir().exists(),
        "real XDG worktrees dir must never be created under --sandbox"
    );

    let shadow_path = isolator
        .open_thread_worktree(&plain_dir, "sb-shadow-1", None)
        .expect("open sandbox shadow");
    assert!(
        shadow_path.starts_with(std::fs::canonicalize(&shadow_base).unwrap_or(shadow_base.clone())),
        "sandbox shadow {} must live inside {}",
        shadow_path.display(),
        shadow_base.display()
    );
    assert!(
        !grein_core::paths::shadow_base_dir().exists(),
        "real XDG shadow dir must never be created under --sandbox"
    );

    // Sandbox prefs & settings deps never mutate real_prefs_db on disk.
    let prefs = build_prefs_repository(&config).expect("sandbox prefs");
    prefs.set_theme("dracula").expect("sandbox theme write");
    let settings_deps = build_settings_deps(&config, false).expect("settings deps");
    settings_deps
        .write_repo
        .as_ref()
        .expect("write repo")
        .set_ui_pref("sidebar_width", "40")
        .expect("sandbox settings write");
    let doc_deps = build_doctor_deps(&config, &registry);
    let _ = collect_doctor_report_with(&doc_deps);
    let mtime_after = std::fs::metadata(&real_prefs_db)
        .expect("meta after")
        .modified()
        .expect("mtime after");
    assert_eq!(
        mtime_before, mtime_after,
        "sandbox must not write real prefs DB"
    );
    let disk_store = UserPrefsStore::open_read_only_snapshot(&real_prefs_db).expect("read disk");
    assert_eq!(
        disk_store.theme().expect("disk theme").as_deref(),
        Some("nord")
    );

    // Terminal setup --apply / --revert rejected under --sandbox.
    for (apply, revert) in [(true, false), (false, true)] {
        let err = dispatch_cli(
            Some(Command::Terminal(TerminalArgs {
                command: TerminalCommand::Setup(TerminalSetupArgs {
                    app: "auto".to_string(),
                    dry_run: false,
                    apply,
                    revert,
                    json: false,
                }),
            })),
            &config,
            &registry,
            Arc::clone(&prefs),
        )
        .await
        .expect_err("terminal mutation must be rejected under --sandbox");
        assert!(err.to_string().contains("--sandbox"));
    }

    assert_eq!(
        exec_reload::in_process_exit_disposition(grein_tui::TuiExitReason::Reload),
        ExitDisposition::Reload
    );
    assert_eq!(
        exec_reload::in_process_exit_disposition(grein_tui::TuiExitReason::Quit),
        ExitDisposition::Exit
    );
}

#[test]
fn build_prefs_repository_returns_err_when_sandbox_store_fails_without_falling_back() {
    let temp = tempfile::tempdir().expect("tempdir");
    let bad_prefs_dir = temp.path().join("prefs_is_a_dir");
    std::fs::create_dir_all(&bad_prefs_dir).expect("mkdir");

    let mut config = BootstrapConfig::from_env(InitialSessionMode::Agent);
    config.sandbox = true;
    config.prefs_db_path = Some(bad_prefs_dir);

    let err = match build_prefs_repository(&config) {
        Ok(_) => {
            panic!("sandbox prefs failure must return Err instead of falling back to real prefs DB")
        }
        Err(err) => err,
    };
    assert!(!err.to_string().is_empty());
}
