use super::*;
use crate::engine::{
    AgentSessionPort, AgentTurnPort, AutocompleteContextPort, EngineEvent, EngineEventPort,
    PermissionDecisionPayload, ProfileUseCasePort, ServerInfoPort, SessionSnapshot,
    ShellCommandResult, ShellUseCasePort, TerminalPtyUseCasePort, ThreadSummary, ThreadUseCasePort,
    TranscriptEntry, TurnDispatchResult, WorktreeUseCasePort,
};

struct QuotaErrorEngine(fn() -> EngineError);

#[async_trait::async_trait]
impl ThreadUseCasePort for QuotaErrorEngine {
    async fn ensure_main_thread(&self) -> Result<ThreadSummary, EngineError> {
        unreachable!()
    }
    async fn fork_thread(&self, _: Option<&str>) -> Result<ThreadSummary, EngineError> {
        unreachable!()
    }
    async fn fork_thread_with_title(
        &self,
        _: Option<&str>,
        _: Option<&str>,
    ) -> Result<ThreadSummary, EngineError> {
        unreachable!()
    }
    async fn create_root_thread(&self, _: Option<&str>) -> Result<ThreadSummary, EngineError> {
        unreachable!()
    }
    async fn rename_thread(&self, _: &str, _: &str) -> Result<ThreadSummary, EngineError> {
        unreachable!()
    }
    async fn list_threads(&self) -> Result<Vec<ThreadSummary>, EngineError> {
        Ok(Vec::new())
    }
    async fn get_transcript(&self) -> Result<Vec<TranscriptEntry>, EngineError> {
        Ok(Vec::new())
    }
    async fn get_thread_transcript(&self, _: &str) -> Result<Vec<TranscriptEntry>, EngineError> {
        Ok(Vec::new())
    }
    async fn merge_thread(&self, _: &str) -> Result<ThreadSummary, EngineError> {
        unreachable!()
    }
    async fn merge_thread_with_summary(
        &self,
        _: &str,
        _: Option<&str>,
        _: Option<&str>,
    ) -> Result<ThreadSummary, EngineError> {
        unreachable!()
    }
    async fn snapshot(&self) -> Result<SessionSnapshot, EngineError> {
        unreachable!()
    }
}

#[async_trait::async_trait]
impl AgentTurnPort for QuotaErrorEngine {
    async fn send_turn(&self, _: &str) -> Result<TurnDispatchResult, EngineError> {
        unreachable!()
    }
    async fn send_turn_for_thread(
        &self,
        _: &str,
        _: &str,
    ) -> Result<TurnDispatchResult, EngineError> {
        unreachable!()
    }
    async fn resolve_permission(
        &self,
        _: PermissionDecisionPayload,
    ) -> Result<EngineEvent, EngineError> {
        unreachable!()
    }
    async fn cancel_turn(&self, _: &str) -> Result<(), EngineError> {
        Ok(())
    }
    async fn provider_quota(
        &self,
        _: Option<&str>,
    ) -> Result<Option<ProviderQuotaSnapshot>, EngineError> {
        Err((self.0)())
    }
}

#[async_trait::async_trait]
impl ShellUseCasePort for QuotaErrorEngine {
    async fn run_shell_command(&self, _: &str, _: &str) -> Result<ShellCommandResult, EngineError> {
        unreachable!()
    }
}
impl ProfileUseCasePort for QuotaErrorEngine {}
impl ServerInfoPort for QuotaErrorEngine {}
impl AgentSessionPort for QuotaErrorEngine {}
impl TerminalPtyUseCasePort for QuotaErrorEngine {}
impl WorktreeUseCasePort for QuotaErrorEngine {}
impl crate::engine::RaceUseCasePort for QuotaErrorEngine {}
impl crate::engine::SnapshotUseCasePort for QuotaErrorEngine {}
impl crate::engine::ReviewInboxPort for QuotaErrorEngine {}
impl AutocompleteContextPort for QuotaErrorEngine {}
#[async_trait::async_trait]
impl EngineEventPort for QuotaErrorEngine {
    async fn ping(&self) -> Result<(), EngineError> {
        Ok(())
    }
}

#[tokio::test]
async fn provider_quota_maps_unsupported_error_to_none_and_surfaces_transport_error() {
    let unsupported = EngineClientPort::new(QuotaErrorEngine(|| {
        EngineError::Protocol("running grein daemon is outdated (-32601 method not found)".into())
    }));
    assert_eq!(
        unsupported
            .provider_quota(None)
            .await
            .expect("unsupported maps to None"),
        None
    );

    let transport = EngineClientPort::new(QuotaErrorEngine(|| {
        EngineError::Transport("agy usage --json timed out".into())
    }));
    let err = transport
        .provider_quota(None)
        .await
        .expect_err("transport error preserved");
    assert!(err.to_string().contains("timed out"));
}
