use std::io;

use tokio::sync::mpsc;

pub use grein_core::port::dto::{
    AgentConfigChoice, AgentConfigOption, AgentOptionsSnapshot, AgentProviderInfo,
    AgentSessionListResult, AgentSessionSummary, AgentSlashCommand, CreateSnapshotRequest,
    EnqueueTurnResult, ExecutionSpan, HydratedSession, HydratedThread, HydratedTurn,
    ImageAttachment, LiveThreadPhase as CoreLiveThreadPhase, PermissionDecisionPayload,
    PermissionDecisionScope, PermissionOption, PlanEntry, PlanEntryStatus, ProfileSummary,
    ProviderQuotaBucket, ProviderQuotaGroup, ProviderQuotaSnapshot, PtyCell, PtyColor,
    PtyMouseEncoding, PtyMouseMode, PtyScreenSnapshot, QueuedTurnSummary, RaceApplyPreflight,
    RaceResolutionMode, RaceSnapshot, RaceStatus, RacerSnapshot, RacerSpec, RacerStatus,
    RemovedQueuedTurn, ResolveRaceWinnerRequest, ResolveRaceWinnerResult, ResolveReviewItemInput,
    RestoreSnapshotRequest, RestoreSnapshotResult, ReviewInboxFilter, ReviewItem, ReviewItemKind,
    ReviewItemPriority, ReviewItemStatus, RewindAndForkRequest, RewindAndForkResult,
    SideQuestionContextMode, SideQuestionDispatchResult, SnapshotBackend, SnapshotDiffSummary,
    SnapshotTrigger, SpanKind, SpanPhase, StartRaceRequest, SubagentSnapshot, SubagentStatus,
    SubagentTranscriptEntry, SubagentTranscriptEntryKind, SubagentTranscriptSnapshot, ThreadMeta,
    ThreadQueueSnapshot, ThreadStatus, TuiEngineEvent, UserPreferencesSnapshot, WorkspaceSnapshot,
    WorktreeDiffStat, WorktreeEntry, DEFAULT_MAX_SNAPSHOTS_PER_THREAD,
};
pub use grein_core::{RaceId, ReviewItemId, SnapshotId};

/// Service provider interface for loading and persisting user preferences.
#[async_trait::async_trait]
pub trait PreferencesPort: Send + Sync {
    async fn load_preferences(&self) -> io::Result<UserPreferencesSnapshot>;
    async fn save_theme_preference(&self, theme: &str) -> io::Result<()>;
    async fn save_theme_color_override(
        &self,
        _token: &str,
        _value: Option<&str>,
    ) -> io::Result<()> {
        Ok(())
    }
    async fn save_keybinding_preference(&self, action: &str, binding: &str) -> io::Result<()>;
    async fn remove_keybinding_preference(&self, action: &str) -> io::Result<()>;
    async fn save_ui_pref(&self, key: &str, value: &str) -> io::Result<()>;
}

/// Service provider interface between the TUI and an engine implementation.
#[async_trait::async_trait]
pub trait TuiEnginePort: Send + Sync {
    async fn hydrate_session(&self) -> io::Result<HydratedSession>;
    async fn send_turn(&self, thread_id: &str, prompt: &str) -> io::Result<()>;
    async fn fork_thread(&self, thread_id: &str, anchor_id: &str) -> io::Result<String>;
    async fn merge_thread(&self, source_id: &str, target_id: &str) -> io::Result<()>;
    async fn resolve_permission(&self, request_id: &str, approved: bool) -> io::Result<()>;
    async fn resolve_permission_decision(
        &self,
        payload: PermissionDecisionPayload,
    ) -> io::Result<()> {
        self.resolve_permission(&payload.request_id, payload.allow)
            .await
    }
    async fn subscribe_events(&self) -> io::Result<mpsc::UnboundedReceiver<TuiEngineEvent>>;

    async fn fork_branch(
        &self,
        source_thread_id: &str,
        title: Option<&str>,
    ) -> io::Result<HydratedThread> {
        let id = self
            .fork_thread(source_thread_id, title.unwrap_or(""))
            .await?;
        Ok(HydratedThread {
            id,
            title: title
                .filter(|t| !t.trim().is_empty())
                .unwrap_or("Branch")
                .to_string(),
            ..HydratedThread::default()
        })
    }

    async fn cancel_turn(&self, _thread_id: &str) -> io::Result<()> {
        Ok(())
    }

    async fn run_shell_command(&self, _thread_id: &str, _command: &str) -> io::Result<()> {
        Ok(())
    }

    async fn delete_thread(&self, _thread_id: &str) -> Result<String, String> {
        Err("delete_thread not supported".to_string())
    }

    async fn thread_metadata(&self) -> Result<Vec<ThreadMeta>, String> {
        Ok(Vec::new())
    }

    fn broadcasts_metadata_on_mutations(&self) -> bool {
        false
    }

    async fn merge_thread_with_summary(
        &self,
        source_id: &str,
        target_id: &str,
        _summary: Option<&str>,
    ) -> io::Result<()> {
        self.merge_thread(source_id, target_id).await
    }

    async fn create_root(&self, _title: Option<&str>) -> io::Result<HydratedThread> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "create_root not supported",
        ))
    }

    async fn rename_thread(&self, _thread_id: &str, _title: &str) -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "rename_thread not supported",
        ))
    }

    async fn agent_options(&self, thread_id: &str) -> io::Result<AgentOptionsSnapshot> {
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
    ) -> io::Result<AgentOptionsSnapshot> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "set_agent_config not supported",
        ))
    }

    async fn create_terminal(
        &self,
        _parent_thread_id: Option<&str>,
        _title: Option<&str>,
        _cwd: Option<&str>,
        _rows: u16,
        _cols: u16,
    ) -> io::Result<HydratedThread> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "create_terminal not supported",
        ))
    }

    async fn pty_write(&self, _thread_id: &str, _bytes: Vec<u8>) -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "pty_write not supported",
        ))
    }

    async fn pty_resize(&self, _thread_id: &str, _rows: u16, _cols: u16) -> io::Result<()> {
        Ok(())
    }

    async fn pty_snapshot(
        &self,
        _thread_id: &str,
        _rows: u16,
        _cols: u16,
    ) -> io::Result<PtyScreenSnapshot> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "pty_snapshot not supported",
        ))
    }

    async fn ensure_thread_worktree(&self, _thread_id: &str) -> io::Result<String> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "ensure_thread_worktree not supported",
        ))
    }

    async fn list_worktrees(&self) -> io::Result<Vec<WorktreeEntry>> {
        Ok(Vec::new())
    }

    async fn switch_thread_worktree(
        &self,
        _thread_id: &str,
        _target_path: &str,
    ) -> io::Result<String> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "switch_thread_worktree not supported",
        ))
    }

    async fn remove_worktree(&self, _path: &str, _force: bool) -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "remove_worktree not supported",
        ))
    }

    async fn pty_scroll(&self, _thread_id: &str, _delta: isize) -> io::Result<PtyScreenSnapshot> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "pty_scroll not supported",
        ))
    }

    async fn pty_restart(
        &self,
        _thread_id: &str,
        _rows: u16,
        _cols: u16,
    ) -> io::Result<PtyScreenSnapshot> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "pty_restart not supported",
        ))
    }

    async fn worktree_diff_preview(&self, _path: &str) -> io::Result<String> {
        Ok(String::new())
    }

    async fn worktree_diff_stats(
        &self,
        _thread_ids: Option<&[String]>,
    ) -> Result<Vec<WorktreeDiffStat>, String> {
        Ok(Vec::new())
    }

    async fn prune_worktrees(&self) -> io::Result<String> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "prune_worktrees is not supported",
        ))
    }

    async fn load_preferences(&self) -> io::Result<UserPreferencesSnapshot> {
        Ok(UserPreferencesSnapshot::default())
    }

    async fn save_theme_preference(&self, _theme: &str) -> io::Result<()> {
        Ok(())
    }

    async fn save_theme_color_override(
        &self,
        _token: &str,
        _value: Option<&str>,
    ) -> io::Result<()> {
        Ok(())
    }

    async fn save_keybinding_preference(&self, _action: &str, _binding: &str) -> io::Result<()> {
        Ok(())
    }

    async fn remove_keybinding_preference(&self, _action: &str) -> io::Result<()> {
        Ok(())
    }

    async fn save_ui_preference(&self, _key: &str, _value: &str) -> io::Result<()> {
        Ok(())
    }

    async fn list_recent_user_prompts(&self, _limit: usize) -> io::Result<Vec<String>> {
        Ok(Vec::new())
    }

    async fn list_workspace_files(&self, _root: Option<&str>) -> io::Result<Vec<String>> {
        Ok(Vec::new())
    }

    async fn create_root_in_cwd(
        &self,
        title: Option<&str>,
        _cwd: Option<&str>,
    ) -> io::Result<HydratedThread> {
        self.create_root(title).await
    }

    async fn create_root_with_profile(
        &self,
        title: Option<&str>,
        cwd: Option<&str>,
        profile_id: Option<&str>,
    ) -> io::Result<HydratedThread> {
        let _ = profile_id;
        self.create_root_in_cwd(title, cwd).await
    }

    async fn list_profiles(&self) -> io::Result<Vec<ProfileSummary>> {
        Ok(Vec::new())
    }

    async fn set_default_profile(&self, _profile_id: &str) -> io::Result<()> {
        Ok(())
    }

    async fn list_agent_providers(&self) -> io::Result<Vec<AgentProviderInfo>> {
        Ok(Vec::new())
    }

    async fn create_agent_thread(
        &self,
        title: Option<&str>,
        cwd: Option<&str>,
        _parent_thread_id: Option<&str>,
        _agent_provider: Option<&str>,
    ) -> io::Result<HydratedThread> {
        self.create_root_in_cwd(title, cwd).await
    }

    async fn create_group(
        &self,
        _title: Option<&str>,
        _parent_thread_id: Option<&str>,
    ) -> io::Result<HydratedThread> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "create_group not supported",
        ))
    }

    async fn fork_branch_with_provider(
        &self,
        source_thread_id: &str,
        title: Option<&str>,
        _agent_provider: Option<&str>,
    ) -> io::Result<HydratedThread> {
        self.fork_branch(source_thread_id, title).await
    }

    async fn switch_thread_provider(
        &self,
        _thread_id: &str,
        _provider: &str,
    ) -> io::Result<String> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "switch_thread_provider not supported",
        ))
    }

    async fn list_agent_sessions(
        &self,
        _thread_id: &str,
        _cwd: Option<&str>,
    ) -> io::Result<AgentSessionListResult> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "list_agent_sessions not supported",
        ))
    }

    async fn resume_agent_session(
        &self,
        _thread_id: &str,
        _session_id: &str,
        _cwd: Option<&str>,
        _title: Option<&str>,
    ) -> io::Result<HydratedThread> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "resume_agent_session not supported",
        ))
    }

    async fn reset_thread_session(&self, _thread_id: &str) -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "reset_thread_session not supported",
        ))
    }

    async fn set_thread_cwd(&self, _thread_id: &str, _cwd: &str) -> io::Result<String> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "set_thread_cwd not supported",
        ))
    }

    async fn send_turn_with_attachments(
        &self,
        thread_id: &str,
        prompt: &str,
        attachments: &[ImageAttachment],
    ) -> io::Result<()> {
        if attachments.is_empty() {
            return self.send_turn(thread_id, prompt).await;
        }
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "send_turn_with_attachments not supported",
        ))
    }

    async fn enqueue_thread_turn(
        &self,
        thread_id: &str,
        prompt: &str,
        attachments: &[ImageAttachment],
    ) -> io::Result<EnqueueTurnResult> {
        self.send_turn_with_attachments(thread_id, prompt, attachments)
            .await?;
        Ok(EnqueueTurnResult {
            queue_id: String::new(),
            started: true,
        })
    }

    async fn edit_queued_turn(
        &self,
        _thread_id: &str,
        _queue_id: &str,
        _prompt: &str,
    ) -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "edit_queued_turn not supported",
        ))
    }

    async fn remove_queued_turn(
        &self,
        _thread_id: &str,
        _queue_id: &str,
    ) -> io::Result<RemovedQueuedTurn> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "remove_queued_turn not supported",
        ))
    }

    async fn resume_turn_queue(&self, _thread_id: &str) -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "resume_turn_queue not supported",
        ))
    }

    async fn steer_thread_turn(
        &self,
        _thread_id: &str,
        _prompt: &str,
        _attachments: &[ImageAttachment],
    ) -> io::Result<EnqueueTurnResult> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "steer_thread_turn not supported",
        ))
    }

    async fn submit_side_question(
        &self,
        _thread_id: Option<&str>,
        _question_id: Option<&str>,
        _prompt: &str,
        _mode: SideQuestionContextMode,
        _acp_session_id: Option<&str>,
    ) -> io::Result<SideQuestionDispatchResult> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "submit_side_question not supported",
        ))
    }

    async fn close_side_question(
        &self,
        _thread_id: Option<&str>,
        _acp_session_id: &str,
    ) -> io::Result<()> {
        Ok(())
    }

    async fn provider_quota(
        &self,
        _thread_id: Option<&str>,
    ) -> io::Result<Option<ProviderQuotaSnapshot>> {
        Ok(None)
    }

    async fn list_subagents(
        &self,
    ) -> io::Result<std::collections::HashMap<String, Vec<SubagentSnapshot>>> {
        Ok(std::collections::HashMap::new())
    }

    async fn subagent_transcript(
        &self,
        _thread_id: &str,
        _subagent_id: &str,
    ) -> io::Result<Option<SubagentTranscriptSnapshot>> {
        Ok(None)
    }

    async fn dismiss_subagent(&self, _thread_id: &str, _subagent_id: &str) -> io::Result<bool> {
        Ok(false)
    }

    async fn dismiss_terminal_subagents(&self, _thread_id: &str) -> io::Result<usize> {
        Ok(0)
    }

    async fn list_execution_spans(&self, _thread_id: &str) -> io::Result<Vec<ExecutionSpan>> {
        Ok(Vec::new())
    }

    async fn start_race(&self, _req: StartRaceRequest) -> Result<RaceSnapshot, String> {
        Err("start_race not supported".to_string())
    }

    async fn list_races(&self) -> Result<Vec<RaceSnapshot>, String> {
        Ok(Vec::new())
    }

    async fn preflight_race_winner(
        &self,
        _race_id: &RaceId,
        _winner_thread_id: &str,
    ) -> Result<RaceSnapshot, String> {
        Err("preflight_race_winner not supported".to_string())
    }

    async fn resolve_race_winner(
        &self,
        _req: ResolveRaceWinnerRequest,
    ) -> Result<ResolveRaceWinnerResult, String> {
        Err("resolve_race_winner not supported".to_string())
    }

    async fn cancel_race(&self, _race_id: &RaceId) -> Result<RaceSnapshot, String> {
        Err("cancel_race not supported".to_string())
    }

    async fn list_snapshots(
        &self,
        _thread_id: Option<&str>,
    ) -> Result<Vec<WorkspaceSnapshot>, String> {
        Ok(Vec::new())
    }

    async fn create_snapshot(
        &self,
        _req: CreateSnapshotRequest,
    ) -> Result<WorkspaceSnapshot, String> {
        Err("create_snapshot not supported".to_string())
    }

    async fn snapshot_diff(
        &self,
        _snapshot_id: &SnapshotId,
        _compare_to: Option<&SnapshotId>,
    ) -> Result<SnapshotDiffSummary, String> {
        Err("snapshot_diff not supported".to_string())
    }

    async fn rewind_and_fork_snapshot(
        &self,
        _req: RewindAndForkRequest,
    ) -> Result<RewindAndForkResult, String> {
        Err("rewind_and_fork_snapshot not supported".to_string())
    }

    async fn restore_snapshot(
        &self,
        _req: RestoreSnapshotRequest,
    ) -> Result<RestoreSnapshotResult, String> {
        Err("restore_snapshot not supported".to_string())
    }

    async fn set_snapshot_pinned(
        &self,
        _snapshot_id: &SnapshotId,
        _pinned: bool,
    ) -> Result<bool, String> {
        Err("set_snapshot_pinned not supported".to_string())
    }

    async fn list_review_items(
        &self,
        _filter: ReviewInboxFilter,
    ) -> Result<Vec<ReviewItem>, String> {
        Ok(Vec::new())
    }

    async fn resolve_review_item(
        &self,
        _input: ResolveReviewItemInput,
    ) -> Result<ReviewItem, String> {
        Err("resolve_review_item not supported".to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pty_screen_snapshot_serde_defaults_new_fields() {
        let legacy_json = r#"{
            "rows": 24,
            "cols": 80,
            "cells": [],
            "cursor_row": 0,
            "cursor_col": 0,
            "hide_cursor": false,
            "application_cursor": false,
            "bracketed_paste": false,
            "alternate_screen": false,
            "exited": false,
            "exit_code": null
        }"#;
        let snap: PtyScreenSnapshot =
            serde_json::from_str(legacy_json).expect("deserialize legacy snapshot");
        assert_eq!(snap.scrollback_offset, 0);
        assert_eq!(snap.cwd, None);
        assert!(snap.row_wrapped.is_empty());
        assert_eq!(snap.mouse_protocol_mode, PtyMouseMode::None);
        assert_eq!(snap.mouse_protocol_encoding, PtyMouseEncoding::Default);
    }

    #[tokio::test]
    async fn preferences_port_is_object_safe() {
        struct MemPrefs;
        #[async_trait::async_trait]
        impl PreferencesPort for MemPrefs {
            async fn load_preferences(&self) -> io::Result<UserPreferencesSnapshot> {
                Ok(UserPreferencesSnapshot::default())
            }

            async fn save_theme_preference(&self, _theme: &str) -> io::Result<()> {
                Ok(())
            }

            async fn save_keybinding_preference(
                &self,
                _action: &str,
                _binding: &str,
            ) -> io::Result<()> {
                Ok(())
            }

            async fn remove_keybinding_preference(&self, _action: &str) -> io::Result<()> {
                Ok(())
            }

            async fn save_ui_pref(&self, _key: &str, _value: &str) -> io::Result<()> {
                Ok(())
            }
        }

        let port: std::sync::Arc<dyn PreferencesPort> = std::sync::Arc::new(MemPrefs);
        assert_eq!(
            port.load_preferences().await.unwrap(),
            UserPreferencesSnapshot::default()
        );
        port.save_theme_preference("nord").await.unwrap();
        port.save_theme_color_override("accent", Some("#88c0d0"))
            .await
            .unwrap();
        port.save_theme_color_override("accent", None)
            .await
            .unwrap();
        port.save_keybinding_preference("quit", "q").await.unwrap();
        port.remove_keybinding_preference("quit").await.unwrap();
        port.save_ui_pref("sidebar_mode", "fixed").await.unwrap();
    }
}
