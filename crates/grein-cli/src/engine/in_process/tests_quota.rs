use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use grein_acp::{
    AcpInitializeResult, AcpSessionInfo, AcpSpawnConfig, AgentDriver, AgentDriverError,
    AgentDriverFactory, DriverEvent,
};
use grein_core::port::dto::{ProviderQuotaBucket, ProviderQuotaGroup, ProviderQuotaSnapshot};
use grein_core::port::outbound::SessionRepository;
use grein_core::storage::sqlite::SqliteStorage;
use tokio::sync::mpsc;

use super::super::ports::{AgentTurnPort, ProviderQuotaPort, ThreadUseCasePort};
use super::super::types::{EngineError, RegisteredAgentProvider};
use super::super::EngineClient;
use super::{EngineDependencies, InProcessEngine};
use crate::subagent_watch::NoopSubagentObserver;

struct DummyDriver;

#[async_trait]
impl AgentDriver for DummyDriver {
    fn is_running(&self) -> bool {
        true
    }
    async fn initialize(&self) -> Result<AcpInitializeResult, AgentDriverError> {
        Ok(AcpInitializeResult::default())
    }
    async fn authenticate(&self, _method_id: &str) -> Result<(), AgentDriverError> {
        Ok(())
    }
    async fn new_session(
        &self,
        _cwd: &Path,
        _system_prompt_append: Option<&str>,
    ) -> Result<AcpSessionInfo, AgentDriverError> {
        unreachable!()
    }
    async fn send_prompt(
        &self,
        _session_id: &str,
        _prompt: &str,
    ) -> Result<mpsc::UnboundedReceiver<DriverEvent>, AgentDriverError> {
        unreachable!()
    }
    async fn respond_permission(
        &self,
        _request_id: serde_json::Value,
        _option_id: Option<&str>,
    ) -> Result<(), AgentDriverError> {
        Ok(())
    }
    async fn cancel_session(&self, _session_id: &str) -> Result<(), AgentDriverError> {
        Ok(())
    }
    async fn close_session(&self, _session_id: &str) -> Result<(), AgentDriverError> {
        Ok(())
    }
    async fn shutdown(&self) -> Result<(), AgentDriverError> {
        Ok(())
    }
}

struct DummyFactory;

#[async_trait]
impl AgentDriverFactory for DummyFactory {
    async fn spawn(
        &self,
        _config: &AcpSpawnConfig,
    ) -> Result<Arc<dyn AgentDriver>, AgentDriverError> {
        Ok(Arc::new(DummyDriver))
    }
}

#[derive(Default)]
struct RecordedQuotaCall {
    calls: Mutex<Vec<(String, String, String, PathBuf)>>,
}

struct MockProviderQuotaPort {
    recorded: Arc<RecordedQuotaCall>,
    result: Result<(), String>,
}

#[async_trait]
impl ProviderQuotaPort for MockProviderQuotaPort {
    async fn fetch_quota(
        &self,
        provider_id: &str,
        display_name: &str,
        executable: &str,
        cwd: &Path,
    ) -> Result<ProviderQuotaSnapshot, EngineError> {
        self.recorded.calls.lock().unwrap().push((
            provider_id.to_string(),
            display_name.to_string(),
            executable.to_string(),
            cwd.to_path_buf(),
        ));
        if let Err(msg) = &self.result {
            return Err(EngineError::Transport(msg.clone()));
        }
        Ok(ProviderQuotaSnapshot {
            provider_id: provider_id.to_string(),
            provider_display_name: display_name.to_string(),
            groups: vec![ProviderQuotaGroup {
                name: "Claude".into(),
                description: None,
                buckets: vec![ProviderQuotaBucket {
                    id: "claude-5h".into(),
                    name: "5h".into(),
                    window: "5h".into(),
                    remaining_fraction: 0.88,
                    reset_time: Some("2026-12-13T15:00:00Z".into()),
                    description: None,
                }],
            }],
        })
    }
}

fn make_provider(
    id: &str,
    display_name: &str,
    executable: Option<&str>,
    quota_provider: Option<Arc<dyn ProviderQuotaPort>>,
) -> RegisteredAgentProvider {
    RegisteredAgentProvider {
        id: id.to_string(),
        plugin_id: format!("agent.{id}"),
        display_name: display_name.to_string(),
        kind: "acp".to_string(),
        available: true,
        executable: executable.map(str::to_string),
        args: Vec::new(),
        auth_method: None,
        install_hint: None,
        driver_factory: Arc::new(DummyFactory),
        subagent_observer: Arc::new(NoopSubagentObserver::new()),
        quota_provider,
    }
}

#[tokio::test]
async fn provider_quota_runs_nonblocking_during_active_turn_lock_and_forwards_through_arc_and_client(
) {
    let temp = tempfile::tempdir().expect("tempdir");
    let thread_dir = temp.path().join("thread-ws");
    std::fs::create_dir_all(&thread_dir).expect("mkdir");

    let recorded = Arc::new(RecordedQuotaCall::default());
    let quota_port: Arc<dyn ProviderQuotaPort> = Arc::new(MockProviderQuotaPort {
        recorded: Arc::clone(&recorded),
        result: Ok(()),
    });

    let storage = Arc::new(SqliteStorage::in_memory().expect("in_memory"));
    let mut deps = EngineDependencies::for_storage(
        storage as Arc<dyn SessionRepository>,
        temp.path().to_path_buf(),
        None,
    );
    deps.providers = vec![
        make_provider(
            "agy",
            "Antigravity (agy)",
            Some("/usr/bin/agy"),
            Some(quota_port),
        ),
        make_provider("claude", "Claude Code", Some("/usr/bin/claude"), None),
    ];

    let engine = Arc::new(InProcessEngine::with_dependencies(deps).expect("engine"));
    let main = engine.ensure_main_thread().await.expect("main");
    let thread_with_cwd = engine
        .create_agent_thread(
            Some("Custom"),
            Some(&thread_dir.to_string_lossy()),
            None,
            Some("agy"),
        )
        .await
        .expect("create_agent_thread");

    // Hold the per-thread turn lock across quota queries to prove QuotaService never blocks on it.
    let _turn_lock = engine
        .runtime
        .acquire_thread_turn_lock(&thread_with_cwd.thread_id)
        .await
        .expect("acquire lock");

    let snap = tokio::time::timeout(
        Duration::from_millis(250),
        engine.provider_quota(Some(&thread_with_cwd.thread_id)),
    )
    .await
    .expect("must not block on turn lock")
    .expect("provider_quota ok")
    .expect("quota snapshot");
    assert_eq!(snap.provider_id, "agy");
    assert_eq!(snap.groups[0].buckets[0].remaining_fraction, 0.88);

    // Verify Arc<InProcessEngine> and EngineClient forward rather than dropping to default Ok(None).
    let client = EngineClient::in_process(Arc::clone(&engine));
    let client_snap = client
        .provider_quota(None)
        .await
        .expect("client ok")
        .expect("client snapshot");
    assert_eq!(client_snap.provider_id, "agy");

    // Verify thread without explicit provider falls back to default provider, and Claude returns Ok(None).
    let claude_thread = engine
        .create_agent_thread(Some("Claude"), None, None, Some("claude"))
        .await
        .expect("claude thread");
    assert_eq!(
        engine
            .provider_quota(Some(&claude_thread.thread_id))
            .await
            .expect("claude ok"),
        None
    );

    let main_snap = engine
        .provider_quota(Some(&main.thread_id))
        .await
        .expect("main ok")
        .expect("main uses default agy");
    assert_eq!(main_snap.provider_id, "agy");

    let calls = recorded.calls.lock().unwrap();
    let expected_thread_dir = std::fs::canonicalize(&thread_dir).unwrap_or(thread_dir);
    assert_eq!(calls.len(), 3);
    assert_eq!(
        calls[0],
        (
            "agy".into(),
            "Antigravity (agy)".into(),
            "/usr/bin/agy".into(),
            expected_thread_dir
        )
    );
    assert_eq!(
        calls[1],
        (
            "agy".into(),
            "Antigravity (agy)".into(),
            "/usr/bin/agy".into(),
            temp.path().to_path_buf()
        )
    );
}

#[tokio::test]
async fn provider_quota_handles_missing_provider_missing_executable_and_unknown_thread() {
    let temp = tempfile::tempdir().expect("tempdir");

    // 1. No providers configured -> Ok(None)
    let empty_engine = InProcessEngine::in_memory().expect("in_memory");
    assert_eq!(empty_engine.provider_quota(None).await.expect("ok"), None);

    // 2. Quota provider configured but executable missing -> EngineError::Transport
    let recorded = Arc::new(RecordedQuotaCall::default());
    let quota_port: Arc<dyn ProviderQuotaPort> = Arc::new(MockProviderQuotaPort {
        recorded,
        result: Ok(()),
    });
    let storage = Arc::new(SqliteStorage::in_memory().expect("in_memory"));
    let mut deps = EngineDependencies::for_storage(
        storage as Arc<dyn SessionRepository>,
        temp.path().to_path_buf(),
        None,
    );
    deps.providers = vec![make_provider(
        "agy",
        "Antigravity (agy)",
        None,
        Some(quota_port),
    )];
    let engine = InProcessEngine::with_dependencies(deps).expect("engine");

    let err = engine
        .provider_quota(None)
        .await
        .expect_err("missing executable must error");
    assert!(matches!(err, EngineError::Transport(ref m) if m.contains("no executable")));

    let missing_err = engine
        .provider_quota(Some("nonexistent-thread-id"))
        .await
        .expect_err("unknown thread must return NotFound");
    assert!(matches!(missing_err, EngineError::NotFound(_)));
}
