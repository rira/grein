mod arc_impls;

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use grein_acp::{AcpMcpServer, AcpSpawnConfig, SecurityPolicy};
use grein_core::blackboard::BlackboardEntry;
use grein_core::model::{RaceId, ReviewItemId, SnapshotId, Thread, ThreadId, ThreadKind};
use grein_core::port::dto::{
    AgentOptionsSnapshot, AgentProviderInfo, AgentSessionListResult, CreateSnapshotRequest,
    EngineStreamEvent, EnqueueTurnResult, ExecutionSpan, ProfileSummary, ProviderQuotaSnapshot,
    PtyScreenSnapshot, RaceSnapshot, RemovedQueuedTurn, ResolveRaceWinnerRequest,
    ResolveRaceWinnerResult, ResolveReviewItemInput, RestoreSnapshotRequest, RestoreSnapshotResult,
    ReviewInboxFilter, ReviewItem, RewindAndForkRequest, RewindAndForkResult, ServerInfo,
    SideQuestionContextMode, SideQuestionDispatchResult, SnapshotDiffSummary, StartRaceRequest,
    SubagentSnapshot, SubagentTranscriptSnapshot, ThreadMeta, ThreadQueueSnapshot,
    UpdateReviewItemInput, UpsertReviewItemInput, WorkspaceSnapshot, WorktreeDiffStat,
    WorktreeEntry,
};
use grein_core::profiles::{IsolationBackend, ProfileConfig, DEFAULT_PROFILE_NAME};
use grein_core::remote_group::RemoteGroupTarget;
use grein_workspace::{WorkspaceSnapshotPort, WorktreePatchPort};
use tokio::sync::mpsc;

use super::types::{
    AgentMetaEntry, EngineError, EngineEvent, ImageAttachment, PermissionDecisionPayload,
    SessionSnapshot, ShellCommandResult, ThreadSummary, TranscriptEntry, TurnDispatchResult,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IsolationBackendKey(pub IsolationBackend);

impl Hash for IsolationBackendKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.0.as_str().hash(state);
    }
}

impl From<IsolationBackend> for IsolationBackendKey {
    fn from(backend: IsolationBackend) -> Self {
        Self(backend)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparedSpawn {
    pub spawn_config: AcpSpawnConfig,
    pub mcp_servers: Vec<AcpMcpServer>,
    pub pod_name: Option<String>,
    pub session_cwd: Option<PathBuf>,
}

pub trait AgentIsolationPort: Send + Sync {
    fn driver_scope_key(&self, profile: &ProfileConfig, _scope_key: &str) -> String {
        if profile.isolation.isolate_host_config || profile.name != DEFAULT_PROFILE_NAME {
            format!("profile:{}", profile.name)
        } else {
            DEFAULT_PROFILE_NAME.to_string()
        }
    }

    fn tracks_pod_scope(&self) -> bool {
        false
    }

    fn prepare_spawn(
        &self,
        profile: &ProfileConfig,
        scope_key: &str,
        workspace_dir: &Path,
        base_spawn: AcpSpawnConfig,
        state_dir: &Path,
    ) -> Result<PreparedSpawn, String>;

    fn teardown_scope(&self, _scope_key: &str) -> Result<(), String> {
        Ok(())
    }
}

pub type WorkspaceRoutingFactory = Arc<
    dyn Fn(
            Option<PathBuf>,
            Option<PathBuf>,
            Option<PathBuf>,
        ) -> (Arc<dyn WorktreePatchPort>, Arc<dyn WorkspaceSnapshotPort>)
        + Send
        + Sync,
>;

pub trait PolicyResolverPort: Send + Sync {
    fn build_runtime_policy(&self, mode: &str, cwd: &Path) -> SecurityPolicy;
    fn build_profile_runtime_policy(
        &self,
        global_mode: &str,
        cwd: &Path,
        profile: &ProfileConfig,
    ) -> SecurityPolicy;
}

#[async_trait]
pub trait ProviderQuotaPort: Send + Sync {
    async fn fetch_quota(
        &self,
        provider_id: &str,
        display_name: &str,
        executable: &str,
        cwd: &Path,
    ) -> Result<ProviderQuotaSnapshot, EngineError>;
}

#[async_trait]
pub trait ThreadUseCasePort: Send + Sync {
    async fn ensure_main_thread(&self) -> Result<ThreadSummary, EngineError>;
    async fn fork_thread(&self, parent_node_id: Option<&str>)
        -> Result<ThreadSummary, EngineError>;
    async fn fork_thread_with_title(
        &self,
        source_thread_or_node: Option<&str>,
        title: Option<&str>,
    ) -> Result<ThreadSummary, EngineError>;
    async fn fork_thread_with_provider(
        &self,
        source_thread_or_node: Option<&str>,
        title: Option<&str>,
        _agent_provider: Option<&str>,
    ) -> Result<ThreadSummary, EngineError> {
        self.fork_thread_with_title(source_thread_or_node, title)
            .await
    }
    async fn create_root_thread(&self, title: Option<&str>) -> Result<ThreadSummary, EngineError>;
    async fn create_root_thread_in_cwd(
        &self,
        title: Option<&str>,
        _cwd: Option<&str>,
    ) -> Result<ThreadSummary, EngineError> {
        self.create_root_thread(title).await
    }
    async fn create_root_with_profile(
        &self,
        title: Option<&str>,
        cwd: Option<&str>,
        _profile_id: Option<&str>,
    ) -> Result<ThreadSummary, EngineError> {
        self.create_root_thread_in_cwd(title, cwd).await
    }
    async fn create_root_with_profile_and_provider(
        &self,
        title: Option<&str>,
        cwd: Option<&str>,
        profile_id: Option<&str>,
        agent_provider: Option<&str>,
    ) -> Result<ThreadSummary, EngineError> {
        if agent_provider.is_some() && profile_id.is_none() {
            self.create_agent_thread(title, cwd, None, agent_provider)
                .await
        } else {
            self.create_root_with_profile(title, cwd, profile_id).await
        }
    }
    async fn create_agent_thread(
        &self,
        title: Option<&str>,
        cwd: Option<&str>,
        _parent_thread_id: Option<&str>,
        _agent_provider: Option<&str>,
    ) -> Result<ThreadSummary, EngineError> {
        self.create_root_thread_in_cwd(title, cwd).await
    }
    async fn create_group(
        &self,
        _title: Option<&str>,
        _parent_thread_id: Option<&str>,
    ) -> Result<ThreadSummary, EngineError> {
        Err(EngineError::Protocol(
            "create_group not supported".to_string(),
        ))
    }
    async fn create_group_in_cwd(
        &self,
        title: Option<&str>,
        parent_thread_id: Option<&str>,
        _cwd: Option<&str>,
    ) -> Result<ThreadSummary, EngineError> {
        self.create_group(title, parent_thread_id).await
    }
    async fn create_remote_group(
        &self,
        _title: String,
        _parent_thread_id: Option<ThreadId>,
        _target: RemoteGroupTarget,
    ) -> Result<Thread, EngineError> {
        Err(EngineError::Protocol(
            "create_remote_group not supported".to_string(),
        ))
    }
    async fn rename_thread(
        &self,
        thread_id: &str,
        title: &str,
    ) -> Result<ThreadSummary, EngineError>;
    async fn list_threads(&self) -> Result<Vec<ThreadSummary>, EngineError>;
    async fn get_transcript(&self) -> Result<Vec<TranscriptEntry>, EngineError>;
    async fn get_thread_transcript(
        &self,
        thread_id: &str,
    ) -> Result<Vec<TranscriptEntry>, EngineError>;
    async fn get_thread_transcripts(
        &self,
        thread_ids: &[String],
    ) -> Result<HashMap<String, Vec<TranscriptEntry>>, EngineError> {
        let mut out = HashMap::with_capacity(thread_ids.len());
        for thread_id in thread_ids {
            out.insert(
                thread_id.clone(),
                self.get_thread_transcript(thread_id).await?,
            );
        }
        Ok(out)
    }
    async fn merge_thread(&self, thread_id: &str) -> Result<ThreadSummary, EngineError>;
    async fn merge_thread_with_summary(
        &self,
        source_id: &str,
        target_id: Option<&str>,
        summary: Option<&str>,
    ) -> Result<ThreadSummary, EngineError>;
    async fn snapshot(&self) -> Result<SessionSnapshot, EngineError>;
    async fn thread_metadata(&self) -> Result<Vec<ThreadMeta>, EngineError> {
        Ok(Vec::new())
    }
    async fn delete_thread(&self, _thread_id: &str) -> Result<String, EngineError> {
        Err(EngineError::Protocol(
            "delete_thread not supported".to_string(),
        ))
    }
    async fn reset_thread_session(&self, _thread_id: &str) -> Result<(), EngineError> {
        Err(EngineError::Protocol(
            "reset_thread_session not supported".to_string(),
        ))
    }
    async fn set_thread_cwd(&self, _thread_id: &str, _cwd: &str) -> Result<String, EngineError> {
        Err(EngineError::Protocol(
            "set_thread_cwd not supported".to_string(),
        ))
    }
    async fn focus_or_create_workspace_root(&self, _cwd: &Path) -> Result<ThreadId, EngineError> {
        Err(EngineError::Protocol(
            "focus_or_create_workspace_root not supported".to_string(),
        ))
    }
    async fn focus_or_create_workspace_for_mode(
        &self,
        cwd: &Path,
        _kind: ThreadKind,
    ) -> Result<ThreadId, EngineError> {
        self.focus_or_create_workspace_root(cwd).await
    }
    async fn focus_or_create_workspace_for_mode_and_profile(
        &self,
        cwd: &Path,
        kind: ThreadKind,
        _profile_id: Option<&str>,
    ) -> Result<ThreadId, EngineError> {
        self.focus_or_create_workspace_for_mode(cwd, kind).await
    }
}

#[async_trait]
pub trait ProfileUseCasePort: Send + Sync {
    async fn list_profiles(&self) -> Result<Vec<ProfileSummary>, EngineError> {
        Ok(vec![ProfileConfig::builtin_default().summary(true)])
    }
    async fn set_default_profile(&self, _name: &str) -> Result<(), EngineError> {
        Err(EngineError::Protocol(
            "set_default_profile not supported".to_string(),
        ))
    }
}

#[async_trait]
pub trait ServerInfoPort: Send + Sync {
    async fn server_info(&self) -> Result<Option<ServerInfo>, EngineError> {
        Ok(None)
    }
}

#[async_trait]
pub trait AgentSessionPort: Send + Sync {
    async fn list_agent_sessions(
        &self,
        _thread_id: &str,
        _cwd: Option<&str>,
    ) -> Result<AgentSessionListResult, EngineError> {
        Err(EngineError::Protocol(
            "list_agent_sessions not supported".to_string(),
        ))
    }
    async fn resume_agent_session(
        &self,
        _thread_id: &str,
        _session_id: &str,
        _cwd: Option<&str>,
        _title: Option<&str>,
    ) -> Result<ThreadSummary, EngineError> {
        Err(EngineError::Protocol(
            "resume_agent_session not supported".to_string(),
        ))
    }
}

#[async_trait]
pub trait AgentTurnPort: Send + Sync {
    async fn send_turn(&self, prompt: &str) -> Result<TurnDispatchResult, EngineError>;
    async fn send_turn_for_thread(
        &self,
        thread_id: &str,
        prompt: &str,
    ) -> Result<TurnDispatchResult, EngineError>;
    async fn send_turn_with_attachments(
        &self,
        thread_id: &str,
        prompt: &str,
        attachments: &[ImageAttachment],
    ) -> Result<(), EngineError> {
        if attachments.is_empty() {
            self.send_turn_for_thread(thread_id, prompt)
                .await
                .map(|_| ())
        } else {
            Err(EngineError::Protocol(
                "send_turn_with_attachments not supported".to_string(),
            ))
        }
    }
    async fn enqueue_thread_turn(
        &self,
        _thread_id: &str,
        _prompt: &str,
        _attachments: &[ImageAttachment],
    ) -> Result<EnqueueTurnResult, EngineError> {
        Err(EngineError::Protocol(
            "enqueue_thread_turn not supported".to_string(),
        ))
    }
    async fn edit_queued_turn(
        &self,
        _thread_id: &str,
        _queue_id: &str,
        _prompt: &str,
    ) -> Result<(), EngineError> {
        Err(EngineError::Protocol(
            "edit_queued_turn not supported".to_string(),
        ))
    }
    async fn remove_queued_turn(
        &self,
        _thread_id: &str,
        _queue_id: &str,
    ) -> Result<RemovedQueuedTurn, EngineError> {
        Err(EngineError::Protocol(
            "remove_queued_turn not supported".to_string(),
        ))
    }
    async fn resume_turn_queue(&self, _thread_id: &str) -> Result<(), EngineError> {
        Err(EngineError::Protocol(
            "resume_turn_queue not supported".to_string(),
        ))
    }
    async fn steer_thread_turn(
        &self,
        _thread_id: &str,
        _prompt: &str,
        _attachments: &[ImageAttachment],
    ) -> Result<EnqueueTurnResult, EngineError> {
        Err(EngineError::Protocol(
            "steer_thread_turn not supported".to_string(),
        ))
    }
    async fn list_turn_queues(&self) -> Result<Vec<ThreadQueueSnapshot>, EngineError> {
        Ok(Vec::new())
    }
    async fn resolve_permission(
        &self,
        decision: PermissionDecisionPayload,
    ) -> Result<EngineEvent, EngineError>;
    async fn cancel_turn(&self, thread_id: &str) -> Result<(), EngineError>;
    async fn agent_metadata(&self) -> Result<Vec<AgentMetaEntry>, EngineError> {
        Ok(Vec::new())
    }
    async fn agent_options(&self, thread_id: &str) -> Result<AgentOptionsSnapshot, EngineError> {
        Ok(AgentOptionsSnapshot {
            thread_id: thread_id.to_string(),
            config_options: Vec::new(),
            available_commands: Vec::new(),
        })
    }
    async fn set_agent_config(
        &self,
        _thread_id: &str,
        _config_id: &str,
        _value: &str,
        _set_default: bool,
    ) -> Result<AgentOptionsSnapshot, EngineError> {
        Err(EngineError::Protocol(
            "set_agent_config not supported".to_string(),
        ))
    }
    async fn list_agent_providers(&self) -> Result<Vec<AgentProviderInfo>, EngineError> {
        Ok(Vec::new())
    }
    async fn switch_thread_provider(
        &self,
        _thread_id: &str,
        _provider: &str,
    ) -> Result<String, EngineError> {
        Err(EngineError::Protocol(
            "switch_thread_provider not supported".to_string(),
        ))
    }
    async fn submit_side_question(
        &self,
        _thread_id: Option<&str>,
        _question_id: Option<&str>,
        _prompt: &str,
        _mode: SideQuestionContextMode,
        _acp_session_id: Option<&str>,
    ) -> Result<SideQuestionDispatchResult, EngineError> {
        Err(EngineError::Protocol(
            "submit_side_question not supported".to_string(),
        ))
    }
    async fn close_side_question(
        &self,
        _thread_id: Option<&str>,
        _acp_session_id: &str,
    ) -> Result<(), EngineError> {
        Err(EngineError::Protocol(
            "close_side_question not supported".to_string(),
        ))
    }
    async fn provider_quota(
        &self,
        _thread_id: Option<&str>,
    ) -> Result<Option<ProviderQuotaSnapshot>, EngineError> {
        Ok(None)
    }
    async fn list_subagents(&self) -> Result<HashMap<String, Vec<SubagentSnapshot>>, EngineError> {
        Ok(HashMap::new())
    }
    async fn subagent_transcript(
        &self,
        _thread_id: &str,
        _subagent_id: &str,
    ) -> Result<Option<SubagentTranscriptSnapshot>, EngineError> {
        Ok(None)
    }
    async fn dismiss_subagent(
        &self,
        _thread_id: &str,
        _subagent_id: &str,
    ) -> Result<bool, EngineError> {
        Ok(false)
    }
    async fn dismiss_terminal_subagents(&self, _thread_id: &str) -> Result<usize, EngineError> {
        Ok(0)
    }
    async fn list_execution_spans(
        &self,
        _thread_id: &str,
    ) -> Result<Vec<ExecutionSpan>, EngineError> {
        Ok(Vec::new())
    }
}

#[async_trait]
pub trait ShellUseCasePort: Send + Sync {
    async fn run_shell_command(
        &self,
        thread_id: &str,
        command: &str,
    ) -> Result<ShellCommandResult, EngineError>;
}

#[async_trait]
pub trait TerminalPtyUseCasePort: Send + Sync {
    async fn create_terminal(
        &self,
        _parent_thread_id: Option<&str>,
        _title: Option<&str>,
        _cwd: Option<&str>,
        _rows: u16,
        _cols: u16,
    ) -> Result<ThreadSummary, EngineError> {
        Err(EngineError::Protocol(
            "create_terminal not supported".to_string(),
        ))
    }
    async fn pty_write(&self, _thread_id: &str, _bytes: Vec<u8>) -> Result<(), EngineError> {
        Err(EngineError::Protocol("pty_write not supported".to_string()))
    }
    async fn pty_resize(
        &self,
        _thread_id: &str,
        _rows: u16,
        _cols: u16,
    ) -> Result<(), EngineError> {
        Ok(())
    }
    async fn pty_snapshot(
        &self,
        _thread_id: &str,
        _rows: u16,
        _cols: u16,
    ) -> Result<PtyScreenSnapshot, EngineError> {
        Err(EngineError::Protocol(
            "pty_snapshot not supported".to_string(),
        ))
    }
    async fn pty_scroll(
        &self,
        _thread_id: &str,
        _delta: isize,
    ) -> Result<PtyScreenSnapshot, EngineError> {
        Err(EngineError::Protocol(
            "pty_scroll not supported".to_string(),
        ))
    }
    async fn pty_restart(
        &self,
        _thread_id: &str,
        _rows: u16,
        _cols: u16,
    ) -> Result<PtyScreenSnapshot, EngineError> {
        Err(EngineError::Protocol(
            "pty_restart not supported".to_string(),
        ))
    }
}

#[async_trait]
pub trait WorktreeUseCasePort: Send + Sync {
    async fn ensure_thread_worktree(&self, _thread_id: &str) -> Result<String, EngineError> {
        Err(EngineError::Protocol(
            "ensure_thread_worktree not supported".to_string(),
        ))
    }
    async fn list_worktrees(&self) -> Result<Vec<WorktreeEntry>, EngineError> {
        Err(EngineError::Protocol(
            "list_worktrees not supported".to_string(),
        ))
    }
    async fn switch_thread_worktree(
        &self,
        _thread_id: &str,
        _target_path: &str,
    ) -> Result<String, EngineError> {
        Err(EngineError::Protocol(
            "switch_thread_worktree not supported".to_string(),
        ))
    }
    async fn remove_worktree(&self, _path: &str, _force: bool) -> Result<(), EngineError> {
        Err(EngineError::Protocol(
            "remove_worktree not supported".to_string(),
        ))
    }
    async fn worktree_diff_preview(&self, _path: &str) -> Result<String, EngineError> {
        Err(EngineError::Protocol(
            "worktree_diff_preview not supported".to_string(),
        ))
    }
    async fn worktree_diff_stats(
        &self,
        _thread_ids: Option<&[String]>,
    ) -> Result<Vec<WorktreeDiffStat>, EngineError> {
        Ok(Vec::new())
    }
    async fn prune_worktrees(&self) -> Result<String, EngineError> {
        Err(EngineError::Protocol(
            "prune_worktrees not supported".to_string(),
        ))
    }
}

#[async_trait]
pub trait AutocompleteContextPort: Send + Sync {
    async fn list_recent_user_prompts(&self, _limit: usize) -> Result<Vec<String>, EngineError> {
        Ok(Vec::new())
    }
    async fn list_workspace_files(&self, _root: Option<&str>) -> Result<Vec<String>, EngineError> {
        Ok(Vec::new())
    }
}

#[async_trait]
pub trait EngineEventPort: Send + Sync {
    async fn ping(&self) -> Result<(), EngineError>;
    async fn subscribe_events(
        &self,
    ) -> Result<Option<mpsc::Receiver<EngineStreamEvent>>, EngineError> {
        Ok(None)
    }
    async fn set_tool_approval_policy(&self, _mode: &str) -> Result<(), EngineError> {
        Ok(())
    }
}

#[async_trait]
pub trait RaceUseCasePort: Send + Sync {
    async fn start_race(&self, _req: StartRaceRequest) -> Result<RaceSnapshot, EngineError> {
        Err(EngineError::Protocol(
            "start_race not supported".to_string(),
        ))
    }
    async fn list_races(&self) -> Result<Vec<RaceSnapshot>, EngineError> {
        Ok(Vec::new())
    }
    async fn preflight_race_winner(
        &self,
        _race_id: &RaceId,
        _winner_thread_id: &ThreadId,
    ) -> Result<RaceSnapshot, EngineError> {
        Err(EngineError::Protocol(
            "preflight_race_winner not supported".to_string(),
        ))
    }
    async fn resolve_race_winner(
        &self,
        _req: ResolveRaceWinnerRequest,
    ) -> Result<ResolveRaceWinnerResult, EngineError> {
        Err(EngineError::Protocol(
            "resolve_race_winner not supported".to_string(),
        ))
    }
    async fn cancel_race(&self, _race_id: &RaceId) -> Result<RaceSnapshot, EngineError> {
        Err(EngineError::Protocol(
            "cancel_race not supported".to_string(),
        ))
    }
}

#[async_trait]
pub trait SnapshotUseCasePort: Send + Sync {
    async fn list_snapshots(
        &self,
        _thread_id: Option<&str>,
    ) -> Result<Vec<WorkspaceSnapshot>, EngineError> {
        Ok(Vec::new())
    }
    async fn create_snapshot(
        &self,
        _req: CreateSnapshotRequest,
    ) -> Result<WorkspaceSnapshot, EngineError> {
        Err(EngineError::Protocol(
            "create_snapshot not supported".to_string(),
        ))
    }
    async fn snapshot_diff(
        &self,
        _snapshot_id: &SnapshotId,
        _compare_to: Option<&SnapshotId>,
    ) -> Result<SnapshotDiffSummary, EngineError> {
        Err(EngineError::Protocol(
            "snapshot_diff not supported".to_string(),
        ))
    }
    async fn rewind_and_fork_snapshot(
        &self,
        _req: RewindAndForkRequest,
    ) -> Result<RewindAndForkResult, EngineError> {
        Err(EngineError::Protocol(
            "rewind_and_fork_snapshot not supported".to_string(),
        ))
    }
    async fn restore_snapshot(
        &self,
        _req: RestoreSnapshotRequest,
    ) -> Result<RestoreSnapshotResult, EngineError> {
        Err(EngineError::Protocol(
            "restore_snapshot not supported".to_string(),
        ))
    }
    async fn set_snapshot_pinned(
        &self,
        _snapshot_id: SnapshotId,
        _pinned: bool,
    ) -> Result<bool, EngineError> {
        Err(EngineError::Protocol(
            "set_snapshot_pinned not supported".to_string(),
        ))
    }
}

#[async_trait]
pub trait ReviewInboxPort: Send + Sync {
    async fn upsert_review_item(
        &self,
        _input: UpsertReviewItemInput,
    ) -> Result<ReviewItem, EngineError> {
        Err(EngineError::Protocol(
            "upsert_review_item not supported".to_string(),
        ))
    }

    async fn get_review_item(&self, _id: &ReviewItemId) -> Result<Option<ReviewItem>, EngineError> {
        Ok(None)
    }

    async fn update_review_item(
        &self,
        _input: UpdateReviewItemInput,
    ) -> Result<ReviewItem, EngineError> {
        Err(EngineError::Protocol(
            "update_review_item not supported".to_string(),
        ))
    }

    async fn resolve_review_item(
        &self,
        _input: ResolveReviewItemInput,
    ) -> Result<ReviewItem, EngineError> {
        Err(EngineError::Protocol(
            "resolve_review_item not supported".to_string(),
        ))
    }

    async fn list_review_items(
        &self,
        _filter: ReviewInboxFilter,
    ) -> Result<Vec<ReviewItem>, EngineError> {
        Ok(Vec::new())
    }

    async fn list_blackboard_entries(&self) -> Result<Vec<BlackboardEntry>, EngineError> {
        Ok(Vec::new())
    }
}

pub trait UtcClockPort: Send + Sync {
    fn now_rfc3339(&self) -> String;
}

/// Composed inbound engine port combining all 13 segregated use-case ports.
pub trait GreinEngine:
    ThreadUseCasePort
    + ProfileUseCasePort
    + ServerInfoPort
    + AgentSessionPort
    + AgentTurnPort
    + ShellUseCasePort
    + TerminalPtyUseCasePort
    + WorktreeUseCasePort
    + AutocompleteContextPort
    + EngineEventPort
    + RaceUseCasePort
    + SnapshotUseCasePort
    + ReviewInboxPort
    + Send
    + Sync
{
}

impl<T> GreinEngine for T where
    T: ThreadUseCasePort
        + ProfileUseCasePort
        + ServerInfoPort
        + AgentSessionPort
        + AgentTurnPort
        + ShellUseCasePort
        + TerminalPtyUseCasePort
        + WorktreeUseCasePort
        + AutocompleteContextPort
        + EngineEventPort
        + RaceUseCasePort
        + SnapshotUseCasePort
        + ReviewInboxPort
        + Send
        + Sync
        + ?Sized
{
}

/// Backwards-compatible supertrait alias for callers importing `DaemonEngine`.
pub trait DaemonEngine: GreinEngine {}

impl<T: GreinEngine + ?Sized> DaemonEngine for T {}
