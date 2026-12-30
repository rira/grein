use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use grein_acp::{AcpEnvVar, AcpHttpHeader, AcpMcpServer, AcpSpawnConfig};
use grein_core::model::ThreadId;
use grein_core::port::outbound::SessionRepository;
use grein_core::storage::sqlite::SqliteStorage;

use super::{
    is_auto_inject_disabled, maybe_inject_grein_mcp_server_with, resolve_grein_executable_with,
    strip_linux_deleted_suffix, GreinMcpInjectContext, INJECTED_GREIN_MCP_SERVER_NAME,
};
use crate::engine::in_process::{EngineDependencies, InProcessEngine};
use crate::engine::ports::PreparedSpawn;
use crate::engine::{parse_typed_id, AcpBackendConfig, ThreadUseCasePort};
use crate::mcp::{ENV_DAEMON_SOCKET, ENV_THREAD_ID, ENV_WORKSPACE_ROOT};

fn empty_prepared_spawn() -> PreparedSpawn {
    PreparedSpawn {
        spawn_config: AcpSpawnConfig::new("claude-code-acp", Vec::<String>::new()),
        mcp_servers: Vec::new(),
        pod_name: None,
        session_cwd: None,
    }
}

#[cfg(unix)]
fn create_fake_executable(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::write(path, "#!/bin/sh\nexit 0\n").expect("write fake executable");
    let mut perms = std::fs::metadata(path).expect("meta").permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(path, perms).expect("chmod +x");
}

#[cfg(not(unix))]
fn create_fake_executable(path: &Path) {
    std::fs::write(path, "stub").expect("write fake executable");
}

#[test]
fn injects_stdio_grein_mcp_server_with_routing_and_forwarded_env() {
    let mut prepared = empty_prepared_spawn();
    let sock = PathBuf::from("/run/user/1000/grein.sock");
    let bin = PathBuf::from("/usr/local/bin/grein");
    let ws = PathBuf::from("/work/repo");
    let ctx = GreinMcpInjectContext {
        daemon_socket_path: Some(&sock),
        bin_override: Some(&bin),
        thread_id: "thread-123",
        workspace_root: &ws,
        auto_inject_env: None,
        current_exe: None,
        path_env: None,
    };
    let forwarded = HashMap::from([
        ("GREIN_STATE_DIR", "/tmp/state".to_string()),
        ("GREIN_CONFIG_DB", "/tmp/prefs.db".to_string()),
        ("GREIN_RUNTIME_DIR", "   ".to_string()),
    ]);

    let injected =
        maybe_inject_grein_mcp_server_with(&mut prepared, &ctx, |k| forwarded.get(k).cloned());

    assert!(injected);
    assert_eq!(prepared.mcp_servers.len(), 1);
    let AcpMcpServer::Stdio {
        name,
        command,
        args,
        env,
    } = &prepared.mcp_servers[0]
    else {
        panic!("expected Stdio MCP server");
    };
    assert_eq!(name, INJECTED_GREIN_MCP_SERVER_NAME);
    assert_eq!(command, "/usr/local/bin/grein");
    assert_eq!(args, &vec!["mcp".to_string()]);
    assert_eq!(
        env,
        &vec![
            AcpEnvVar {
                name: ENV_DAEMON_SOCKET.to_string(),
                value: "/run/user/1000/grein.sock".to_string(),
            },
            AcpEnvVar {
                name: ENV_THREAD_ID.to_string(),
                value: "thread-123".to_string(),
            },
            AcpEnvVar {
                name: ENV_WORKSPACE_ROOT.to_string(),
                value: "/work/repo".to_string(),
            },
            AcpEnvVar {
                name: "GREIN_STATE_DIR".to_string(),
                value: "/tmp/state".to_string(),
            },
            AcpEnvVar {
                name: "GREIN_CONFIG_DB".to_string(),
                value: "/tmp/prefs.db".to_string(),
            },
        ]
    );
}

#[test]
fn skips_injection_when_podman_isolation_is_active() {
    let mut prepared = empty_prepared_spawn();
    prepared.pod_name = Some("grein-pod-abc".to_string());
    let sock = PathBuf::from("/tmp/grein.sock");
    let bin = PathBuf::from("/usr/local/bin/grein");
    let ws = PathBuf::from("/work/repo");
    let ctx = GreinMcpInjectContext {
        daemon_socket_path: Some(&sock),
        bin_override: Some(&bin),
        thread_id: "thread-1",
        workspace_root: &ws,
        auto_inject_env: None,
        current_exe: None,
        path_env: None,
    };

    let injected = maybe_inject_grein_mcp_server_with(&mut prepared, &ctx, |_| None);

    assert!(!injected);
    assert!(prepared.mcp_servers.is_empty());
}

#[test]
fn skips_injection_when_opt_out_env_disables_it() {
    for raw in ["0", "false", "FALSE", " no ", "off", "Off"] {
        assert!(
            is_auto_inject_disabled(Some(raw)),
            "expected disabled for {raw}"
        );
    }
    assert!(!is_auto_inject_disabled(None));
    assert!(!is_auto_inject_disabled(Some("1")));
    assert!(!is_auto_inject_disabled(Some("true")));

    let mut prepared = empty_prepared_spawn();
    let sock = PathBuf::from("/tmp/grein.sock");
    let bin = PathBuf::from("/usr/local/bin/grein");
    let ws = PathBuf::from("/work/repo");
    let ctx = GreinMcpInjectContext {
        daemon_socket_path: Some(&sock),
        bin_override: Some(&bin),
        thread_id: "thread-1",
        workspace_root: &ws,
        auto_inject_env: Some("0"),
        current_exe: None,
        path_env: None,
    };

    assert!(!maybe_inject_grein_mcp_server_with(
        &mut prepared,
        &ctx,
        |_| None
    ));
    assert!(prepared.mcp_servers.is_empty());
}

#[test]
fn skips_injection_when_user_already_configured_grein_mcp_server() {
    let mut prepared = empty_prepared_spawn();
    prepared.mcp_servers.push(AcpMcpServer::Http {
        name: "grein".to_string(),
        url: "http://127.0.0.1:9999/mcp".to_string(),
        headers: Vec::<AcpHttpHeader>::new(),
    });
    let sock = PathBuf::from("/tmp/grein.sock");
    let bin = PathBuf::from("/usr/local/bin/grein");
    let ws = PathBuf::from("/work/repo");
    let ctx = GreinMcpInjectContext {
        daemon_socket_path: Some(&sock),
        bin_override: Some(&bin),
        thread_id: "thread-1",
        workspace_root: &ws,
        auto_inject_env: None,
        current_exe: None,
        path_env: None,
    };

    let injected = maybe_inject_grein_mcp_server_with(&mut prepared, &ctx, |_| None);

    assert!(!injected);
    assert_eq!(prepared.mcp_servers.len(), 1);
    assert!(matches!(prepared.mcp_servers[0], AcpMcpServer::Http { .. }));
}

#[test]
fn skips_injection_when_user_configured_grein_case_insensitively() {
    for configured_name in ["Grein", "GREIN", " grein "] {
        let mut prepared = empty_prepared_spawn();
        prepared.mcp_servers.push(AcpMcpServer::Stdio {
            name: configured_name.to_string(),
            command: "/custom/grein".to_string(),
            args: vec!["mcp".to_string()],
            env: Vec::new(),
        });
        let sock = PathBuf::from("/tmp/grein.sock");
        let bin = PathBuf::from("/usr/local/bin/grein");
        let ws = PathBuf::from("/work/repo");
        let ctx = GreinMcpInjectContext {
            daemon_socket_path: Some(&sock),
            bin_override: Some(&bin),
            thread_id: "thread-1",
            workspace_root: &ws,
            auto_inject_env: None,
            current_exe: None,
            path_env: None,
        };

        let injected = maybe_inject_grein_mcp_server_with(&mut prepared, &ctx, |_| None);

        assert!(!injected, "expected dedupe for `{configured_name}`");
        assert_eq!(prepared.mcp_servers.len(), 1);
    }
}

#[cfg(unix)]
#[test]
fn skips_non_executable_current_exe_and_falls_back_to_path() {
    use std::os::unix::fs::PermissionsExt;

    let temp = tempfile::tempdir().expect("tempdir");
    let non_exec = temp.path().join("grein-non-exec");
    std::fs::write(&non_exec, "#!/bin/sh\nexit 0\n").expect("write non-exec");
    let mut perms = std::fs::metadata(&non_exec).expect("meta").permissions();
    perms.set_mode(0o644);
    std::fs::set_permissions(&non_exec, perms).expect("chmod 0644");

    let path_dir = temp.path().join("bin");
    std::fs::create_dir_all(&path_dir).expect("mkdir bin");
    let path_bin = path_dir.join("grein");
    create_fake_executable(&path_bin);

    let resolved = resolve_grein_executable_with(None, Some(&non_exec), Some(path_dir.as_os_str()));

    assert_eq!(resolved.as_deref(), Some(path_bin.as_path()));
}

#[test]
fn skips_injection_when_daemon_socket_path_is_none() {
    let mut prepared = empty_prepared_spawn();
    let bin = PathBuf::from("/usr/local/bin/grein");
    let ws = PathBuf::from("/work/repo");
    let ctx = GreinMcpInjectContext {
        daemon_socket_path: None,
        bin_override: Some(&bin),
        thread_id: "thread-1",
        workspace_root: &ws,
        auto_inject_env: None,
        current_exe: None,
        path_env: None,
    };

    let injected = maybe_inject_grein_mcp_server_with(&mut prepared, &ctx, |_| None);

    assert!(!injected);
    assert!(prepared.mcp_servers.is_empty());
}

#[test]
fn strips_linux_deleted_suffix_and_falls_back_to_path_lookup() {
    let temp = tempfile::tempdir().expect("tempdir");
    let upgraded_bin = temp.path().join("grein");
    create_fake_executable(&upgraded_bin);
    let deleted_exe = PathBuf::from(format!("{} (deleted)", upgraded_bin.display()));

    assert_eq!(strip_linux_deleted_suffix(&deleted_exe), upgraded_bin);

    let resolved_deleted = resolve_grein_executable_with(None, Some(&deleted_exe), None);
    assert_eq!(resolved_deleted.as_deref(), Some(upgraded_bin.as_path()));

    let missing_exe = temp.path().join("nonexistent-grein");
    let path_dir = temp.path().join("bin");
    std::fs::create_dir_all(&path_dir).expect("mkdir bin");
    let path_bin = path_dir.join("grein");
    create_fake_executable(&path_bin);

    let resolved_via_path =
        resolve_grein_executable_with(None, Some(&missing_exe), Some(path_dir.as_os_str()));
    assert_eq!(resolved_via_path.as_deref(), Some(path_bin.as_path()));
}

#[tokio::test]
async fn prepare_profile_spawn_for_thread_injects_only_when_daemon_socket_configured() {
    let temp = tempfile::tempdir().expect("tempdir");
    let ws = temp.path().join("workspace");
    std::fs::create_dir_all(&ws).expect("mkdir ws");
    let expected_ws = std::fs::canonicalize(&ws).unwrap_or_else(|_| ws.clone());
    let fake_bin = temp.path().join("grein");
    create_fake_executable(&fake_bin);
    let socket_path = temp.path().join("daemon.sock");

    let storage = Arc::new(SqliteStorage::in_memory().expect("in-memory db"));
    let mut deps =
        EngineDependencies::for_storage(storage as Arc<dyn SessionRepository>, ws.clone(), None);
    deps.grein_bin_override = Some(fake_bin.clone());
    let engine = InProcessEngine::with_dependencies(deps).expect("engine");
    let created = engine.ensure_main_thread().await.expect("main thread");
    let tid = parse_typed_id::<ThreadId>(&created.thread_id).expect("parse tid");
    let thread = engine
        .runtime
        .storage
        .get_thread(&tid)
        .expect("get thread")
        .expect("thread exists");
    let base_cfg = AcpBackendConfig {
        command: "claude-code-acp".to_string(),
        args: Vec::new(),
        auth_method: None,
        cwd: ws.clone(),
    };

    let (_, without_socket) = engine
        .runtime
        .prepare_profile_spawn_for_thread(&thread, &base_cfg)
        .await
        .expect("prepare without socket");
    assert!(
        without_socket.mcp_servers.is_empty(),
        "must not inject without daemon_socket_path"
    );

    engine.set_daemon_socket_path(socket_path.clone());
    let (_, with_socket) = engine
        .runtime
        .prepare_profile_spawn_for_thread(&thread, &base_cfg)
        .await
        .expect("prepare with socket");
    assert_eq!(with_socket.mcp_servers.len(), 1);
    let AcpMcpServer::Stdio {
        name,
        command,
        args,
        env,
    } = &with_socket.mcp_servers[0]
    else {
        panic!("expected Stdio server");
    };
    assert_eq!(name, "grein");
    assert_eq!(command, &fake_bin.to_string_lossy());
    assert_eq!(args, &vec!["mcp".to_string()]);
    assert!(env
        .iter()
        .any(|e| e.name == ENV_DAEMON_SOCKET && e.value == socket_path.to_string_lossy()));
    assert!(env
        .iter()
        .any(|e| e.name == ENV_THREAD_ID && e.value == created.thread_id));
    assert!(
        env.iter()
            .any(|e| e.name == ENV_WORKSPACE_ROOT && e.value == expected_ws.to_string_lossy()),
        "expected {ENV_WORKSPACE_ROOT}={} in {env:?}",
        expected_ws.display()
    );
}
