use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{mpsc, Arc};

use grein_acp::AcpSpawnConfig;
use grein_core::profiles::{
    IsolationBackend, IsolationConfig, McpServerConfig, McpTransport, PodmanProfileConfig,
    ProfileConfig, WorkspaceMountMode,
};
use grein_workspace::{sanitize_pod_name, ContainerError, ContainerRuntimePort, PodInfo};

use crate::test_bind::ScriptedContainerRuntime;

use super::profile_runtime::{
    sanitize_sidecar_name, AgentIsolationPort, HostIsolatedConfigProvider,
    PodmanPodIsolationProvider,
};

#[test]
fn sanitize_sidecar_name_lowercases_and_caps_at_63_chars() {
    let name = sanitize_sidecar_name(
        "grein-pod-UpperCase-Very-Long-Profile-Name-1234567890",
        "Sidecar_Server_With_Very_Long_Name_Exceeding_Limit",
    );
    assert!(name.len() <= 63, "len {} > 63: {name}", name.len());
    assert_eq!(name, name.to_ascii_lowercase());
    assert!(name
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphanumeric()));
}

#[test]
fn podman_rollback_does_not_remove_existing_sibling_pod_on_failure() {
    let temp = tempfile::tempdir().expect("tempdir");
    let rt = Arc::new(ScriptedContainerRuntime::new().with_sidecar_outcomes([
        Ok(None),
        Err(ContainerError::CommandFailed {
            command: "podman run".into(),
            code: 125,
            stderr: "second thread sidecar failed".into(),
        }),
    ]));
    let provider =
        PodmanPodIsolationProvider::new(Arc::clone(&rt) as Arc<dyn ContainerRuntimePort>);

    let mut prof = ProfileConfig::builtin_default();
    prof.name = "sibling-pod".to_string();
    prof.isolation = IsolationConfig {
        backend: IsolationBackend::Podman,
        isolate_host_config: true,
        podman: Some(PodmanProfileConfig {
            image: "ghcr.io/grein/dev:1".into(),
            network: "none".into(),
            workspace_mount: WorkspaceMountMode::ReadOnly,
            encapsulate_shell: false,
            auth_mounts: Vec::new(),
            extra_args: Vec::new(),
        }),
    };
    prof.mcp_servers.push(McpServerConfig {
        name: "sidecar".into(),
        transport: McpTransport::Container,
        command: None,
        args: Vec::new(),
        url: Some("http://127.0.0.1:8080".into()),
        headers: BTreeMap::new(),
        env: BTreeMap::new(),
        env_from_host: Vec::new(),
        image: Some("ghcr.io/grein/sidecar:1".into()),
        network: Some("none".into()),
        mounts: Vec::new(),
        read_only_root: true,
    });

    let state_dir = temp.path().join("state");
    let prepared1 = provider
        .prepare_spawn(
            &prof,
            "shared-root",
            temp.path(),
            AcpSpawnConfig::new("claude", Vec::<String>::new()),
            &state_dir,
        )
        .expect("first sibling succeeds");
    assert_eq!(
        prepared1.session_cwd.as_deref(),
        Some(Path::new("/workspace"))
    );

    let err = provider
        .prepare_spawn(
            &prof,
            "shared-root",
            temp.path(),
            AcpSpawnConfig::new("claude", Vec::<String>::new()),
            &state_dir,
        )
        .expect_err("second sibling fails");
    assert!(err.contains("second thread sidecar failed"));
    assert!(
        rt.removed_pods().is_empty(),
        "second thread rollback must NOT remove sibling thread's live pod"
    );
    assert!(
        provider.pod_name_for_scope("shared-root").is_some(),
        "first sibling pod scope must stay tracked"
    );
}

#[test]
fn host_isolated_teardown_scope_removes_mcp_json_secrets() {
    let temp = tempfile::tempdir().expect("tempdir");
    let provider = HostIsolatedConfigProvider::new();
    let mut prof = ProfileConfig::builtin_default();
    prof.name = "secret-host".to_string();
    prof.isolation.isolate_host_config = true;
    prof.mcp_servers.push(McpServerConfig {
        name: "api".into(),
        transport: McpTransport::Stdio,
        command: Some("mcp-bin".into()),
        args: Vec::new(),
        url: None,
        headers: BTreeMap::new(),
        env: BTreeMap::from([("SECRET_KEY".into(), "top-secret".into())]),
        env_from_host: Vec::new(),
        image: None,
        network: None,
        mounts: Vec::new(),
        read_only_root: false,
    });

    let state_dir = temp.path().join("state");
    provider
        .prepare_spawn(
            &prof,
            "root-host-1",
            temp.path(),
            AcpSpawnConfig::new("claude", Vec::<String>::new()),
            &state_dir,
        )
        .expect("prepare_spawn");
    let mcp_json = state_dir
        .join("profiles")
        .join("secret-host")
        .join("root-host-1")
        .join("mcp.json");
    assert!(mcp_json.exists(), "mcp.json must be created");

    provider
        .teardown_scope("root-host-1")
        .expect("teardown_scope");
    assert!(
        !mcp_json.exists(),
        "teardown_scope must remove mcp.json secrets"
    );
}

#[test]
fn podman_teardown_scope_serializes_with_prepare_spawn_via_scope_lock() {
    let (started_tx, started_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let rt = Arc::new(ScriptedContainerRuntime::new().with_remove_pod_gate(started_tx, release_rx));
    let provider = Arc::new(PodmanPodIsolationProvider::new(
        Arc::clone(&rt) as Arc<dyn ContainerRuntimePort>
    ));

    let temp = tempfile::tempdir().expect("tempdir");
    let state_dir = temp.path().join("state");
    let mut prof = ProfileConfig::builtin_default();
    prof.name = "lock-test".to_string();
    prof.isolation = IsolationConfig {
        backend: IsolationBackend::Podman,
        isolate_host_config: true,
        podman: Some(PodmanProfileConfig {
            image: "ghcr.io/grein/dev:1".into(),
            network: "none".into(),
            workspace_mount: WorkspaceMountMode::ReadOnly,
            encapsulate_shell: false,
            auth_mounts: Vec::new(),
            extra_args: Vec::new(),
        }),
    };

    // Seed the scope so teardown_scope executes remove_pod while holding the scope lock.
    provider
        .prepare_spawn(
            &prof,
            "scope-lock-1",
            temp.path(),
            AcpSpawnConfig::new("claude", Vec::<String>::new()),
            &state_dir,
        )
        .expect("initial prepare_spawn");
    rt.clear_ensure_pod_calls();

    let prov_teardown = Arc::clone(&provider);
    let teardown_handle = std::thread::spawn(move || prov_teardown.teardown_scope("scope-lock-1"));
    started_rx
        .recv_timeout(std::time::Duration::from_secs(2))
        .expect("teardown entered remove_pod");

    let prov_spawn = Arc::clone(&provider);
    let ws_path = temp.path().to_path_buf();
    let state_clone = state_dir.clone();
    let spawn_handle = std::thread::spawn(move || {
        prov_spawn.prepare_spawn(
            &prof,
            "scope-lock-1",
            &ws_path,
            AcpSpawnConfig::new("claude", Vec::<String>::new()),
            &state_clone,
        )
    });

    std::thread::sleep(std::time::Duration::from_millis(60));
    assert!(
        rt.ensure_pod_calls().is_empty(),
        "prepare_spawn must block on scope_lock until teardown_scope completes"
    );

    let _ = release_tx.send(());
    teardown_handle.join().unwrap().expect("teardown_scope");
    spawn_handle.join().unwrap().expect("prepare_spawn");
    assert!(!rt.ensure_pod_calls().is_empty());
}

#[test]
fn podman_adopts_preexisting_pod_and_cleans_up_on_teardown() {
    let temp = tempfile::tempdir().expect("tempdir");
    let pod_name = sanitize_pod_name("adopt-pod", "scope-1");
    let rt = Arc::new(
        ScriptedContainerRuntime::new().with_managed_pods(vec![PodInfo {
            id: "pod-id-1".into(),
            name: pod_name.clone(),
            status: "Running".into(),
        }]),
    );
    let provider =
        PodmanPodIsolationProvider::new(Arc::clone(&rt) as Arc<dyn ContainerRuntimePort>);

    let mut prof = ProfileConfig::builtin_default();
    prof.name = "adopt-pod".to_string();
    prof.isolation = IsolationConfig {
        backend: IsolationBackend::Podman,
        isolate_host_config: true,
        podman: Some(PodmanProfileConfig {
            image: "ghcr.io/grein/dev:1".into(),
            network: "none".into(),
            workspace_mount: WorkspaceMountMode::ReadOnly,
            encapsulate_shell: false,
            auth_mounts: Vec::new(),
            extra_args: Vec::new(),
        }),
    };

    let state_dir = temp.path().join("state");
    let prepared = provider
        .prepare_spawn(
            &prof,
            "scope-1",
            temp.path(),
            AcpSpawnConfig::new("claude", Vec::<String>::new()),
            &state_dir,
        )
        .expect("prepare_spawn should adopt pre-existing pod");
    assert_eq!(prepared.pod_name.as_deref(), Some(pod_name.as_str()));

    let mcp_json = state_dir.join("pods").join(&pod_name).join("mcp.json");
    assert!(mcp_json.exists(), "mcp.json should exist before teardown");

    provider
        .teardown_scope("scope-1")
        .expect("teardown_scope should succeed");
    assert_eq!(
        rt.removed_pods(),
        vec![pod_name],
        "teardown_scope must remove adopted pre-existing pod"
    );
    assert!(!mcp_json.exists(), "teardown_scope must remove mcp.json");
}
