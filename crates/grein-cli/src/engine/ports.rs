use async_trait::async_trait;
use grein_acp::{AcpMcpServer, AcpSpawnConfig};
use grein_core::model::{ThreadId, ThreadKind};
use grein_core::port::dto::{
    AgentOptionsSnapshot, AgentProviderInfo, AgentSessionListResult, EngineStreamEvent,
    ProfileSummary, PtyScreenSnapshot, ServerInfo, ThreadMeta, WorktreeEntry,
};
use grein_core::profiles::ProfileConfig;
use std::path::Path;
use std::sync::Arc;
use tokio::sync::mpsc;

use super::types::{
    AgentMetaEntry, EngineError, EngineEvent, ImageAttachment, PermissionDecisionPayload,
    SessionSnapshot, ShellCommandResult, ThreadSummary, TranscriptEntry, TurnDispatchResult,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparedSpawn {
    pub spawn_config: AcpSpawnConfig,
    pub mcp_servers: Vec<AcpMcpServer>,
    pub pod_name: Option<String>,
}

pub trait AgentIsolationPort: Send + Sync {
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
    async fn set_thread_cwd(
        &self,
        _thread_id: &str,
        _cwd: &str,
    ) -> Result<String, EngineError> {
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
    async fn list_profiles(&self) -> Result<Vec<ProfileSummary>, EngineError> {
        Ok(vec![
            grein_core::profiles::ProfileConfig::builtin_default().summary(true)
        ])
    }
    async fn set_default_profile(&self, _name: &str) -> Result<(), EngineError> {
        Err(EngineError::Protocol(
            "set_default_profile not supported".to_string(),
        ))
    }
    async fn server_info(&self) -> Result<Option<ServerInfo>, EngineError> {
        Ok(None)
    }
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
            self.send_turn_for_thread(thread_id, prompt).await.map(|_| ())
        } else {
            Err(EngineError::Protocol(
                "send_turn_with_attachments not supported".to_string(),
            ))
        }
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
        Err(EngineError::Protocol(
            "pty_write not supported".to_string(),
        ))
    }
    async fn pty_resize(&self, _thread_id: &str, _rows: u16, _cols: u16) -> Result<(), EngineError> {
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
    ) -> Result<Option<mpsc::UnboundedReceiver<EngineStreamEvent>>, EngineError> {
        Ok(None)
    }
    async fn set_tool_approval_policy(&self, _mode: &str) -> Result<(), EngineError> {
        Ok(())
    }
}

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
    async fn list_profiles(&self) -> Result<Vec<ProfileSummary>, EngineError> {
        (**self).list_profiles().await
    }
    async fn set_default_profile(&self, name: &str) -> Result<(), EngineError> {
        (**self).set_default_profile(name).await
    }
    async fn server_info(&self) -> Result<Option<ServerInfo>, EngineError> {
        (**self).server_info().await
    }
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
    ) -> Result<Option<mpsc::UnboundedReceiver<EngineStreamEvent>>, EngineError> {
        (**self).subscribe_events().await
    }
    async fn set_tool_approval_policy(&self, mode: &str) -> Result<(), EngineError> {
        (**self).set_tool_approval_policy(mode).await
    }
}

pub trait UtcClockPort: Send + Sync {
    fn now_rfc3339(&self) -> String;
}

/// Composed inbound engine port combining all 7 segregated use-case ports.
pub trait GreinEngine:
    ThreadUseCasePort
    + AgentTurnPort
    + ShellUseCasePort
    + TerminalPtyUseCasePort
    + WorktreeUseCasePort
    + AutocompleteContextPort
    + EngineEventPort
    + Send
    + Sync
{
}

impl<T> GreinEngine for T where
    T: ThreadUseCasePort
        + AgentTurnPort
        + ShellUseCasePort
        + TerminalPtyUseCasePort
        + WorktreeUseCasePort
        + AutocompleteContextPort
        + EngineEventPort
        + Send
        + Sync
        + ?Sized
{
}

/// Backwards-compatible supertrait alias for callers importing `DaemonEngine`.
pub trait DaemonEngine: GreinEngine {}

impl<T: GreinEngine + ?Sized> DaemonEngine for T {}
