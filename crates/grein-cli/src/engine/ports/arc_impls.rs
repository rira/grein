use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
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
use grein_core::remote_group::RemoteGroupTarget;
use tokio::sync::mpsc;

use super::{
    AgentSessionPort, AgentTurnPort, AutocompleteContextPort, EngineEventPort, ProfileUseCasePort,
    RaceUseCasePort, ReviewInboxPort, ServerInfoPort, ShellUseCasePort, SnapshotUseCasePort,
    TerminalPtyUseCasePort, ThreadUseCasePort, WorktreeUseCasePort,
};
use crate::engine::types::{
    AgentMetaEntry, EngineError, EngineEvent, ImageAttachment, PermissionDecisionPayload,
    SessionSnapshot, ShellCommandResult, ThreadSummary, TranscriptEntry, TurnDispatchResult,
};

#[async_trait]
impl<T: ThreadUseCasePort + ?Sized> ThreadUseCasePort for Arc<T> {
    async fn ensure_main_thread(&self) -> Result<ThreadSummary, EngineError> {
        (**self).ensure_main_thread().await
    }
    async fn fork_thread(
        &self,
        parent_node_id: Option<&str>,
    ) -> Result<ThreadSummary, EngineError> {
        (**self).fork_thread(parent_node_id).await
    }
    async fn fork_thread_with_title(
        &self,
        source_thread_or_node: Option<&str>,
        title: Option<&str>,
    ) -> Result<ThreadSummary, EngineError> {
        (**self)
            .fork_thread_with_title(source_thread_or_node, title)
            .await
    }
    async fn fork_thread_with_provider(
        &self,
        source_thread_or_node: Option<&str>,
        title: Option<&str>,
        agent_provider: Option<&str>,
    ) -> Result<ThreadSummary, EngineError> {
        (**self)
            .fork_thread_with_provider(source_thread_or_node, title, agent_provider)
            .await
    }
    async fn create_root_thread(&self, title: Option<&str>) -> Result<ThreadSummary, EngineError> {
        (**self).create_root_thread(title).await
    }
    async fn create_root_thread_in_cwd(
        &self,
        title: Option<&str>,
        cwd: Option<&str>,
    ) -> Result<ThreadSummary, EngineError> {
        (**self).create_root_thread_in_cwd(title, cwd).await
    }
    async fn create_root_with_profile(
        &self,
        title: Option<&str>,
        cwd: Option<&str>,
        profile_id: Option<&str>,
    ) -> Result<ThreadSummary, EngineError> {
        (**self)
            .create_root_with_profile(title, cwd, profile_id)
            .await
    }
    async fn create_root_with_profile_and_provider(
        &self,
        title: Option<&str>,
        cwd: Option<&str>,
        profile_id: Option<&str>,
        agent_provider: Option<&str>,
    ) -> Result<ThreadSummary, EngineError> {
        (**self)
            .create_root_with_profile_and_provider(title, cwd, profile_id, agent_provider)
            .await
    }
    async fn create_agent_thread(
        &self,
        title: Option<&str>,
        cwd: Option<&str>,
        parent_thread_id: Option<&str>,
        agent_provider: Option<&str>,
    ) -> Result<ThreadSummary, EngineError> {
        (**self)
            .create_agent_thread(title, cwd, parent_thread_id, agent_provider)
            .await
    }
    async fn create_group(
        &self,
        title: Option<&str>,
        parent_thread_id: Option<&str>,
    ) -> Result<ThreadSummary, EngineError> {
        (**self).create_group(title, parent_thread_id).await
    }
    async fn create_group_in_cwd(
        &self,
        title: Option<&str>,
        parent_thread_id: Option<&str>,
        cwd: Option<&str>,
    ) -> Result<ThreadSummary, EngineError> {
        (**self)
            .create_group_in_cwd(title, parent_thread_id, cwd)
            .await
    }
    async fn create_remote_group(
        &self,
        title: String,
        parent_thread_id: Option<ThreadId>,
        target: RemoteGroupTarget,
    ) -> Result<Thread, EngineError> {
        (**self)
            .create_remote_group(title, parent_thread_id, target)
            .await
    }
    async fn rename_thread(
        &self,
        thread_id: &str,
        title: &str,
    ) -> Result<ThreadSummary, EngineError> {
        (**self).rename_thread(thread_id, title).await
    }
    async fn list_threads(&self) -> Result<Vec<ThreadSummary>, EngineError> {
        (**self).list_threads().await
    }
    async fn get_transcript(&self) -> Result<Vec<TranscriptEntry>, EngineError> {
        (**self).get_transcript().await
    }
    async fn get_thread_transcript(
        &self,
        thread_id: &str,
    ) -> Result<Vec<TranscriptEntry>, EngineError> {
        (**self).get_thread_transcript(thread_id).await
    }
    async fn get_thread_transcripts(
        &self,
        thread_ids: &[String],
    ) -> Result<HashMap<String, Vec<TranscriptEntry>>, EngineError> {
        (**self).get_thread_transcripts(thread_ids).await
    }
    async fn merge_thread(&self, thread_id: &str) -> Result<ThreadSummary, EngineError> {
        (**self).merge_thread(thread_id).await
    }
    async fn merge_thread_with_summary(
        &self,
        source_id: &str,
        target_id: Option<&str>,
        summary: Option<&str>,
    ) -> Result<ThreadSummary, EngineError> {
        (**self)
            .merge_thread_with_summary(source_id, target_id, summary)
            .await
    }
    async fn snapshot(&self) -> Result<SessionSnapshot, EngineError> {
        (**self).snapshot().await
    }
    async fn thread_metadata(&self) -> Result<Vec<ThreadMeta>, EngineError> {
        (**self).thread_metadata().await
    }
    async fn delete_thread(&self, thread_id: &str) -> Result<String, EngineError> {
        (**self).delete_thread(thread_id).await
    }
    async fn reset_thread_session(&self, thread_id: &str) -> Result<(), EngineError> {
        (**self).reset_thread_session(thread_id).await
    }
    async fn set_thread_cwd(&self, thread_id: &str, cwd: &str) -> Result<String, EngineError> {
        (**self).set_thread_cwd(thread_id, cwd).await
    }
    async fn focus_or_create_workspace_root(&self, cwd: &Path) -> Result<ThreadId, EngineError> {
        (**self).focus_or_create_workspace_root(cwd).await
    }
    async fn focus_or_create_workspace_for_mode(
        &self,
        cwd: &Path,
        kind: ThreadKind,
    ) -> Result<ThreadId, EngineError> {
        (**self).focus_or_create_workspace_for_mode(cwd, kind).await
    }
    async fn focus_or_create_workspace_for_mode_and_profile(
        &self,
        cwd: &Path,
        kind: ThreadKind,
        profile_id: Option<&str>,
    ) -> Result<ThreadId, EngineError> {
        (**self)
            .focus_or_create_workspace_for_mode_and_profile(cwd, kind, profile_id)
            .await
    }
}

#[async_trait]
impl<T: ProfileUseCasePort + ?Sized> ProfileUseCasePort for Arc<T> {
    async fn list_profiles(&self) -> Result<Vec<ProfileSummary>, EngineError> {
        (**self).list_profiles().await
    }
    async fn set_default_profile(&self, name: &str) -> Result<(), EngineError> {
        (**self).set_default_profile(name).await
    }
}

#[async_trait]
impl<T: ServerInfoPort + ?Sized> ServerInfoPort for Arc<T> {
    async fn server_info(&self) -> Result<Option<ServerInfo>, EngineError> {
        (**self).server_info().await
    }
}

#[async_trait]
impl<T: AgentSessionPort + ?Sized> AgentSessionPort for Arc<T> {
    async fn list_agent_sessions(
        &self,
        thread_id: &str,
        cwd: Option<&str>,
    ) -> Result<AgentSessionListResult, EngineError> {
        (**self).list_agent_sessions(thread_id, cwd).await
    }
    async fn resume_agent_session(
        &self,
        thread_id: &str,
        session_id: &str,
        cwd: Option<&str>,
        title: Option<&str>,
    ) -> Result<ThreadSummary, EngineError> {
        (**self)
            .resume_agent_session(thread_id, session_id, cwd, title)
            .await
    }
}

#[async_trait]
impl<T: AgentTurnPort + ?Sized> AgentTurnPort for Arc<T> {
    async fn send_turn(&self, prompt: &str) -> Result<TurnDispatchResult, EngineError> {
        (**self).send_turn(prompt).await
    }
    async fn send_turn_for_thread(
        &self,
        thread_id: &str,
        prompt: &str,
    ) -> Result<TurnDispatchResult, EngineError> {
        (**self).send_turn_for_thread(thread_id, prompt).await
    }
    async fn send_turn_with_attachments(
        &self,
        thread_id: &str,
        prompt: &str,
        attachments: &[ImageAttachment],
    ) -> Result<(), EngineError> {
        (**self)
            .send_turn_with_attachments(thread_id, prompt, attachments)
            .await
    }
    async fn enqueue_thread_turn(
        &self,
        thread_id: &str,
        prompt: &str,
        attachments: &[ImageAttachment],
    ) -> Result<EnqueueTurnResult, EngineError> {
        (**self)
            .enqueue_thread_turn(thread_id, prompt, attachments)
            .await
    }
    async fn edit_queued_turn(
        &self,
        thread_id: &str,
        queue_id: &str,
        prompt: &str,
    ) -> Result<(), EngineError> {
        (**self).edit_queued_turn(thread_id, queue_id, prompt).await
    }
    async fn remove_queued_turn(
        &self,
        thread_id: &str,
        queue_id: &str,
    ) -> Result<RemovedQueuedTurn, EngineError> {
        (**self).remove_queued_turn(thread_id, queue_id).await
    }
    async fn resume_turn_queue(&self, thread_id: &str) -> Result<(), EngineError> {
        (**self).resume_turn_queue(thread_id).await
    }
    async fn steer_thread_turn(
        &self,
        thread_id: &str,
        prompt: &str,
        attachments: &[ImageAttachment],
    ) -> Result<EnqueueTurnResult, EngineError> {
        (**self)
            .steer_thread_turn(thread_id, prompt, attachments)
            .await
    }
    async fn list_turn_queues(&self) -> Result<Vec<ThreadQueueSnapshot>, EngineError> {
        (**self).list_turn_queues().await
    }
    async fn resolve_permission(
        &self,
        decision: PermissionDecisionPayload,
    ) -> Result<EngineEvent, EngineError> {
        (**self).resolve_permission(decision).await
    }
    async fn cancel_turn(&self, thread_id: &str) -> Result<(), EngineError> {
        (**self).cancel_turn(thread_id).await
    }
    async fn agent_metadata(&self) -> Result<Vec<AgentMetaEntry>, EngineError> {
        (**self).agent_metadata().await
    }
    async fn agent_options(&self, thread_id: &str) -> Result<AgentOptionsSnapshot, EngineError> {
        (**self).agent_options(thread_id).await
    }
    async fn set_agent_config(
        &self,
        thread_id: &str,
        config_id: &str,
        value: &str,
        set_default: bool,
    ) -> Result<AgentOptionsSnapshot, EngineError> {
        (**self)
            .set_agent_config(thread_id, config_id, value, set_default)
            .await
    }
    async fn list_agent_providers(&self) -> Result<Vec<AgentProviderInfo>, EngineError> {
        (**self).list_agent_providers().await
    }
    async fn switch_thread_provider(
        &self,
        thread_id: &str,
        provider: &str,
    ) -> Result<String, EngineError> {
        (**self).switch_thread_provider(thread_id, provider).await
    }
    async fn submit_side_question(
        &self,
        thread_id: Option<&str>,
        question_id: Option<&str>,
        prompt: &str,
        mode: SideQuestionContextMode,
        acp_session_id: Option<&str>,
    ) -> Result<SideQuestionDispatchResult, EngineError> {
        (**self)
            .submit_side_question(thread_id, question_id, prompt, mode, acp_session_id)
            .await
    }
    async fn close_side_question(
        &self,
        thread_id: Option<&str>,
        acp_session_id: &str,
    ) -> Result<(), EngineError> {
        (**self)
            .close_side_question(thread_id, acp_session_id)
            .await
    }
    async fn provider_quota(
        &self,
        thread_id: Option<&str>,
    ) -> Result<Option<ProviderQuotaSnapshot>, EngineError> {
        (**self).provider_quota(thread_id).await
    }
    async fn list_subagents(&self) -> Result<HashMap<String, Vec<SubagentSnapshot>>, EngineError> {
        (**self).list_subagents().await
    }
    async fn subagent_transcript(
        &self,
        thread_id: &str,
        subagent_id: &str,
    ) -> Result<Option<SubagentTranscriptSnapshot>, EngineError> {
        (**self).subagent_transcript(thread_id, subagent_id).await
    }
    async fn dismiss_subagent(
        &self,
        thread_id: &str,
        subagent_id: &str,
    ) -> Result<bool, EngineError> {
        (**self).dismiss_subagent(thread_id, subagent_id).await
    }
    async fn dismiss_terminal_subagents(&self, thread_id: &str) -> Result<usize, EngineError> {
        (**self).dismiss_terminal_subagents(thread_id).await
    }
    async fn list_execution_spans(
        &self,
        thread_id: &str,
    ) -> Result<Vec<ExecutionSpan>, EngineError> {
        (**self).list_execution_spans(thread_id).await
    }
}

#[async_trait]
impl<T: ShellUseCasePort + ?Sized> ShellUseCasePort for Arc<T> {
    async fn run_shell_command(
        &self,
        thread_id: &str,
        command: &str,
    ) -> Result<ShellCommandResult, EngineError> {
        (**self).run_shell_command(thread_id, command).await
    }
}

#[async_trait]
impl<T: TerminalPtyUseCasePort + ?Sized> TerminalPtyUseCasePort for Arc<T> {
    async fn create_terminal(
        &self,
        parent_thread_id: Option<&str>,
        title: Option<&str>,
        cwd: Option<&str>,
        rows: u16,
        cols: u16,
    ) -> Result<ThreadSummary, EngineError> {
        (**self)
            .create_terminal(parent_thread_id, title, cwd, rows, cols)
            .await
    }
    async fn pty_write(&self, thread_id: &str, bytes: Vec<u8>) -> Result<(), EngineError> {
        (**self).pty_write(thread_id, bytes).await
    }
    async fn pty_resize(&self, thread_id: &str, rows: u16, cols: u16) -> Result<(), EngineError> {
        (**self).pty_resize(thread_id, rows, cols).await
    }
    async fn pty_snapshot(
        &self,
        thread_id: &str,
        rows: u16,
        cols: u16,
    ) -> Result<PtyScreenSnapshot, EngineError> {
        (**self).pty_snapshot(thread_id, rows, cols).await
    }
    async fn pty_scroll(
        &self,
        thread_id: &str,
        delta: isize,
    ) -> Result<PtyScreenSnapshot, EngineError> {
        (**self).pty_scroll(thread_id, delta).await
    }
    async fn pty_restart(
        &self,
        thread_id: &str,
        rows: u16,
        cols: u16,
    ) -> Result<PtyScreenSnapshot, EngineError> {
        (**self).pty_restart(thread_id, rows, cols).await
    }
}

#[async_trait]
impl<T: WorktreeUseCasePort + ?Sized> WorktreeUseCasePort for Arc<T> {
    async fn ensure_thread_worktree(&self, thread_id: &str) -> Result<String, EngineError> {
        (**self).ensure_thread_worktree(thread_id).await
    }
    async fn list_worktrees(&self) -> Result<Vec<WorktreeEntry>, EngineError> {
        (**self).list_worktrees().await
    }
    async fn switch_thread_worktree(
        &self,
        thread_id: &str,
        target_path: &str,
    ) -> Result<String, EngineError> {
        (**self)
            .switch_thread_worktree(thread_id, target_path)
            .await
    }
    async fn remove_worktree(&self, path: &str, force: bool) -> Result<(), EngineError> {
        (**self).remove_worktree(path, force).await
    }
    async fn worktree_diff_preview(&self, path: &str) -> Result<String, EngineError> {
        (**self).worktree_diff_preview(path).await
    }
    async fn worktree_diff_stats(
        &self,
        thread_ids: Option<&[String]>,
    ) -> Result<Vec<WorktreeDiffStat>, EngineError> {
        (**self).worktree_diff_stats(thread_ids).await
    }
    async fn prune_worktrees(&self) -> Result<String, EngineError> {
        (**self).prune_worktrees().await
    }
}

#[async_trait]
impl<T: AutocompleteContextPort + ?Sized> AutocompleteContextPort for Arc<T> {
    async fn list_recent_user_prompts(&self, limit: usize) -> Result<Vec<String>, EngineError> {
        (**self).list_recent_user_prompts(limit).await
    }
    async fn list_workspace_files(&self, root: Option<&str>) -> Result<Vec<String>, EngineError> {
        (**self).list_workspace_files(root).await
    }
}

#[async_trait]
impl<T: EngineEventPort + ?Sized> EngineEventPort for Arc<T> {
    async fn ping(&self) -> Result<(), EngineError> {
        (**self).ping().await
    }
    async fn subscribe_events(
        &self,
    ) -> Result<Option<mpsc::Receiver<EngineStreamEvent>>, EngineError> {
        (**self).subscribe_events().await
    }
    async fn set_tool_approval_policy(&self, mode: &str) -> Result<(), EngineError> {
        (**self).set_tool_approval_policy(mode).await
    }
}

#[async_trait]
impl<T: RaceUseCasePort + ?Sized> RaceUseCasePort for Arc<T> {
    async fn start_race(&self, req: StartRaceRequest) -> Result<RaceSnapshot, EngineError> {
        (**self).start_race(req).await
    }
    async fn list_races(&self) -> Result<Vec<RaceSnapshot>, EngineError> {
        (**self).list_races().await
    }
    async fn preflight_race_winner(
        &self,
        race_id: &RaceId,
        winner_thread_id: &ThreadId,
    ) -> Result<RaceSnapshot, EngineError> {
        (**self)
            .preflight_race_winner(race_id, winner_thread_id)
            .await
    }
    async fn resolve_race_winner(
        &self,
        req: ResolveRaceWinnerRequest,
    ) -> Result<ResolveRaceWinnerResult, EngineError> {
        (**self).resolve_race_winner(req).await
    }
    async fn cancel_race(&self, race_id: &RaceId) -> Result<RaceSnapshot, EngineError> {
        (**self).cancel_race(race_id).await
    }
}

#[async_trait]
impl<T: SnapshotUseCasePort + ?Sized> SnapshotUseCasePort for Arc<T> {
    async fn list_snapshots(
        &self,
        thread_id: Option<&str>,
    ) -> Result<Vec<WorkspaceSnapshot>, EngineError> {
        (**self).list_snapshots(thread_id).await
    }
    async fn create_snapshot(
        &self,
        req: CreateSnapshotRequest,
    ) -> Result<WorkspaceSnapshot, EngineError> {
        (**self).create_snapshot(req).await
    }
    async fn snapshot_diff(
        &self,
        snapshot_id: &SnapshotId,
        compare_to: Option<&SnapshotId>,
    ) -> Result<SnapshotDiffSummary, EngineError> {
        (**self).snapshot_diff(snapshot_id, compare_to).await
    }
    async fn rewind_and_fork_snapshot(
        &self,
        req: RewindAndForkRequest,
    ) -> Result<RewindAndForkResult, EngineError> {
        (**self).rewind_and_fork_snapshot(req).await
    }
    async fn restore_snapshot(
        &self,
        req: RestoreSnapshotRequest,
    ) -> Result<RestoreSnapshotResult, EngineError> {
        (**self).restore_snapshot(req).await
    }
    async fn set_snapshot_pinned(
        &self,
        snapshot_id: SnapshotId,
        pinned: bool,
    ) -> Result<bool, EngineError> {
        (**self).set_snapshot_pinned(snapshot_id, pinned).await
    }
}

#[async_trait]
impl<T: ReviewInboxPort + ?Sized> ReviewInboxPort for Arc<T> {
    async fn upsert_review_item(
        &self,
        input: UpsertReviewItemInput,
    ) -> Result<ReviewItem, EngineError> {
        (**self).upsert_review_item(input).await
    }
    async fn get_review_item(&self, id: &ReviewItemId) -> Result<Option<ReviewItem>, EngineError> {
        (**self).get_review_item(id).await
    }
    async fn update_review_item(
        &self,
        input: UpdateReviewItemInput,
    ) -> Result<ReviewItem, EngineError> {
        (**self).update_review_item(input).await
    }
    async fn resolve_review_item(
        &self,
        input: ResolveReviewItemInput,
    ) -> Result<ReviewItem, EngineError> {
        (**self).resolve_review_item(input).await
    }
    async fn list_review_items(
        &self,
        filter: ReviewInboxFilter,
    ) -> Result<Vec<ReviewItem>, EngineError> {
        (**self).list_review_items(filter).await
    }
    async fn list_blackboard_entries(&self) -> Result<Vec<BlackboardEntry>, EngineError> {
        (**self).list_blackboard_entries().await
    }
}
