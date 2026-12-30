use std::collections::HashMap;

use async_trait::async_trait;
use grein_core::model::{Thread, ThreadId};
use grein_core::port::dto::{
    AgentOptionsSnapshot, AgentProviderInfo, AgentSessionListResult, EngineStreamEvent,
    EnqueueTurnResult, ExecutionSpan, ProfileSummary, ProviderQuotaSnapshot, PtyScreenSnapshot,
    RemovedQueuedTurn, SideQuestionContextMode, SideQuestionDispatchResult, SubagentSnapshot,
    SubagentTranscriptSnapshot, ThreadMeta, ThreadQueueSnapshot, WorktreeDiffStat, WorktreeEntry,
};
use grein_core::remote_group::RemoteGroupTarget;
use serde_json::{json, Value};
use tokio::sync::mpsc;

use super::ports::{
    AgentSessionPort, AgentTurnPort, AutocompleteContextPort, EngineEventPort, ProfileUseCasePort,
    ServerInfoPort, ShellUseCasePort, TerminalPtyUseCasePort, ThreadUseCasePort,
    WorktreeUseCasePort,
};
use super::reconnect;
use super::rpc::to_json;
use super::socket_client::UnixSocketEngineClient;
use super::types::{
    AgentMetaEntry, EngineError, EngineEvent, ImageAttachment, PermissionDecisionPayload,
    SessionSnapshot, ShellCommandResult, ThreadSummary, TranscriptEntry, TurnDispatchResult,
};

#[async_trait]
impl ThreadUseCasePort for UnixSocketEngineClient {
    async fn ensure_main_thread(&self) -> Result<ThreadSummary, EngineError> {
        self.call_typed("session.ensure_main_thread", json!({}))
            .await
    }

    async fn fork_thread(
        &self,
        parent_node_id: Option<&str>,
    ) -> Result<ThreadSummary, EngineError> {
        self.fork_thread_with_title(parent_node_id, None).await
    }

    async fn fork_thread_with_title(
        &self,
        source_thread_or_node: Option<&str>,
        title: Option<&str>,
    ) -> Result<ThreadSummary, EngineError> {
        self.fork_thread_with_provider(source_thread_or_node, title, None)
            .await
    }

    async fn fork_thread_with_provider(
        &self,
        source_thread_or_node: Option<&str>,
        title: Option<&str>,
        agent_provider: Option<&str>,
    ) -> Result<ThreadSummary, EngineError> {
        let mut params = serde_json::Map::new();
        if let Some(source) = source_thread_or_node {
            params.insert("parent_node_id".to_string(), json!(source));
        }
        if let Some(title) = title {
            params.insert("title".to_string(), json!(title));
        }
        if let Some(provider) = agent_provider {
            params.insert("agent_provider".to_string(), json!(provider));
        }
        self.call_dedicated_typed("session.fork_thread", Value::Object(params))
            .await
    }

    async fn create_root_thread(&self, title: Option<&str>) -> Result<ThreadSummary, EngineError> {
        ThreadUseCasePort::create_root_thread_in_cwd(self, title, None).await
    }

    async fn create_root_thread_in_cwd(
        &self,
        title: Option<&str>,
        cwd: Option<&str>,
    ) -> Result<ThreadSummary, EngineError> {
        ThreadUseCasePort::create_root_with_profile(self, title, cwd, None).await
    }

    async fn create_root_with_profile(
        &self,
        title: Option<&str>,
        cwd: Option<&str>,
        profile_id: Option<&str>,
    ) -> Result<ThreadSummary, EngineError> {
        self.create_root_with_profile_and_provider(title, cwd, profile_id, None)
            .await
    }

    async fn create_root_with_profile_and_provider(
        &self,
        title: Option<&str>,
        cwd: Option<&str>,
        profile_id: Option<&str>,
        agent_provider: Option<&str>,
    ) -> Result<ThreadSummary, EngineError> {
        let mut params = serde_json::Map::new();
        if let Some(title) = title {
            params.insert("title".to_string(), json!(title));
        }
        if let Some(cwd) = cwd {
            params.insert("cwd".to_string(), json!(cwd));
        }
        if let Some(pid) = profile_id {
            params.insert("profile_id".to_string(), json!(pid));
        }
        if let Some(provider) = agent_provider {
            params.insert("agent_provider".to_string(), json!(provider));
        }
        self.call_dedicated_typed("session.create_root_thread", Value::Object(params))
            .await
    }

    async fn create_agent_thread(
        &self,
        title: Option<&str>,
        cwd: Option<&str>,
        parent_thread_id: Option<&str>,
        agent_provider: Option<&str>,
    ) -> Result<ThreadSummary, EngineError> {
        let mut params = serde_json::Map::new();
        if let Some(title) = title {
            params.insert("title".to_string(), json!(title));
        }
        if let Some(cwd) = cwd {
            params.insert("cwd".to_string(), json!(cwd));
        }
        if let Some(pid) = parent_thread_id {
            params.insert("parent_thread_id".to_string(), json!(pid));
        }
        if let Some(provider) = agent_provider {
            params.insert("agent_provider".to_string(), json!(provider));
        }
        self.call_dedicated_typed("session.create_root_thread", Value::Object(params))
            .await
    }

    async fn create_group(
        &self,
        title: Option<&str>,
        parent_thread_id: Option<&str>,
    ) -> Result<ThreadSummary, EngineError> {
        ThreadUseCasePort::create_group_in_cwd(self, title, parent_thread_id, None).await
    }

    async fn create_group_in_cwd(
        &self,
        title: Option<&str>,
        parent_thread_id: Option<&str>,
        cwd: Option<&str>,
    ) -> Result<ThreadSummary, EngineError> {
        let mut params = serde_json::Map::new();
        if let Some(title) = title {
            params.insert("title".to_string(), json!(title));
        }
        if let Some(pid) = parent_thread_id {
            params.insert("parent_thread_id".to_string(), json!(pid));
        }
        if let Some(cwd) = cwd {
            params.insert("cwd".to_string(), json!(cwd));
        }
        self.call_dedicated_typed("session.create_group", Value::Object(params))
            .await
    }

    async fn create_remote_group(
        &self,
        title: String,
        parent_thread_id: Option<ThreadId>,
        target: RemoteGroupTarget,
    ) -> Result<Thread, EngineError> {
        let mut params = serde_json::Map::new();
        params.insert("title".to_string(), json!(title));
        if let Some(pid) = parent_thread_id {
            params.insert("parent_thread_id".to_string(), json!(pid.0.to_string()));
        }
        params.insert("remote_target".to_string(), to_json(&target)?);
        self.call_dedicated_typed("session.create_remote_group", Value::Object(params))
            .await
    }

    async fn rename_thread(
        &self,
        thread_id: &str,
        title: &str,
    ) -> Result<ThreadSummary, EngineError> {
        self.call_dedicated_typed(
            "session.rename_thread",
            json!({"thread_id": thread_id, "title": title}),
        )
        .await
    }

    async fn list_threads(&self) -> Result<Vec<ThreadSummary>, EngineError> {
        self.call_dedicated_typed("session.list_threads", json!({}))
            .await
    }

    async fn get_transcript(&self) -> Result<Vec<TranscriptEntry>, EngineError> {
        self.call_typed("session.get_transcript", json!({})).await
    }

    async fn get_thread_transcript(
        &self,
        thread_id: &str,
    ) -> Result<Vec<TranscriptEntry>, EngineError> {
        self.call_dedicated_typed("session.get_transcript", json!({"thread_id": thread_id}))
            .await
    }

    async fn merge_thread(&self, thread_id: &str) -> Result<ThreadSummary, EngineError> {
        self.merge_thread_with_summary(thread_id, None, None).await
    }

    async fn merge_thread_with_summary(
        &self,
        source_id: &str,
        target_id: Option<&str>,
        summary: Option<&str>,
    ) -> Result<ThreadSummary, EngineError> {
        let mut params = serde_json::Map::new();
        params.insert("thread_id".to_string(), json!(source_id));
        if let Some(target_id) = target_id {
            params.insert("target_thread_id".to_string(), json!(target_id));
        }
        if let Some(summary) = summary {
            params.insert("summary".to_string(), json!(summary));
        }
        self.call_dedicated_typed("session.merge_thread", Value::Object(params))
            .await
    }

    async fn snapshot(&self) -> Result<SessionSnapshot, EngineError> {
        let threads = self.list_threads().await?;
        let transcript = self.get_transcript().await?;
        Ok(SessionSnapshot {
            node_count: transcript.len(),
            thread_count: threads.len(),
            threads,
        })
    }

    async fn thread_metadata(&self) -> Result<Vec<ThreadMeta>, EngineError> {
        self.call_dedicated_typed("session.thread_metadata", json!({}))
            .await
    }

    async fn delete_thread(&self, thread_id: &str) -> Result<String, EngineError> {
        let val = self
            .call_dedicated("session.delete_thread", json!({"thread_id": thread_id}))
            .await?;
        val.get("next_active_thread_id")
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| EngineError::Protocol("response missing next_active_thread_id".into()))
    }

    async fn reset_thread_session(&self, thread_id: &str) -> Result<(), EngineError> {
        self.call_dedicated("session.reset_thread", json!({"thread_id": thread_id}))
            .await
            .map(|_| ())
    }

    async fn set_thread_cwd(&self, thread_id: &str, cwd: &str) -> Result<String, EngineError> {
        let val = self
            .call_dedicated(
                "session.set_thread_cwd",
                json!({"thread_id": thread_id, "cwd": cwd}),
            )
            .await?;
        val.get("cwd")
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| EngineError::Protocol("response missing cwd".into()))
    }

    async fn focus_or_create_workspace_root(
        &self,
        cwd: &std::path::Path,
    ) -> Result<grein_core::model::ThreadId, EngineError> {
        self.focus_workspace(cwd).await
    }

    async fn focus_or_create_workspace_for_mode(
        &self,
        cwd: &std::path::Path,
        kind: grein_core::model::ThreadKind,
    ) -> Result<grein_core::model::ThreadId, EngineError> {
        self.focus_workspace_for_mode(cwd, kind).await
    }

    async fn focus_or_create_workspace_for_mode_and_profile(
        &self,
        cwd: &std::path::Path,
        kind: grein_core::model::ThreadKind,
        profile_id: Option<&str>,
    ) -> Result<grein_core::model::ThreadId, EngineError> {
        self.focus_workspace_for_mode_and_profile(cwd, kind, profile_id)
            .await
    }
}

#[async_trait]
impl ProfileUseCasePort for UnixSocketEngineClient {
    async fn list_profiles(&self) -> Result<Vec<ProfileSummary>, EngineError> {
        self.call_dedicated_typed("profiles.list", json!({})).await
    }

    async fn set_default_profile(&self, name: &str) -> Result<(), EngineError> {
        self.call_dedicated("profiles.set_default", json!({"name": name}))
            .await
            .map(|_| ())
    }
}

#[async_trait]
impl ServerInfoPort for UnixSocketEngineClient {
    async fn server_info(&self) -> Result<Option<grein_core::port::dto::ServerInfo>, EngineError> {
        self.fetch_server_info().await.map(Some)
    }
}

#[async_trait]
impl AgentSessionPort for UnixSocketEngineClient {
    async fn list_agent_sessions(
        &self,
        thread_id: &str,
        cwd: Option<&str>,
    ) -> Result<AgentSessionListResult, EngineError> {
        let mut params = serde_json::Map::new();
        params.insert("thread_id".to_string(), json!(thread_id));
        if let Some(cwd) = cwd {
            params.insert("cwd".to_string(), json!(cwd));
        }
        self.call_dedicated_typed("session.list_agent_sessions", Value::Object(params))
            .await
    }

    async fn resume_agent_session(
        &self,
        thread_id: &str,
        session_id: &str,
        cwd: Option<&str>,
        title: Option<&str>,
    ) -> Result<ThreadSummary, EngineError> {
        let mut params = serde_json::Map::new();
        params.insert("thread_id".to_string(), json!(thread_id));
        params.insert("session_id".to_string(), json!(session_id));
        if let Some(cwd) = cwd {
            params.insert("cwd".to_string(), json!(cwd));
        }
        if let Some(title) = title {
            params.insert("title".to_string(), json!(title));
        }
        self.call_dedicated_typed("session.resume_agent_session", Value::Object(params))
            .await
    }
}

#[async_trait]
impl AgentTurnPort for UnixSocketEngineClient {
    async fn send_turn(&self, prompt: &str) -> Result<TurnDispatchResult, EngineError> {
        self.call_dedicated_typed("session.send_turn", json!({"prompt": prompt}))
            .await
    }

    async fn send_turn_for_thread(
        &self,
        thread_id: &str,
        prompt: &str,
    ) -> Result<TurnDispatchResult, EngineError> {
        self.call_dedicated_typed(
            "session.send_thread_turn",
            json!({"thread_id": thread_id, "prompt": prompt}),
        )
        .await
    }

    async fn send_turn_with_attachments(
        &self,
        thread_id: &str,
        prompt: &str,
        attachments: &[ImageAttachment],
    ) -> Result<(), EngineError> {
        self.call_dedicated(
            "session.send_thread_turn",
            json!({
                "thread_id": thread_id,
                "prompt": prompt,
                "attachments": attachments,
            }),
        )
        .await
        .map(|_| ())
    }

    async fn enqueue_thread_turn(
        &self,
        thread_id: &str,
        prompt: &str,
        attachments: &[ImageAttachment],
    ) -> Result<EnqueueTurnResult, EngineError> {
        self.call_dedicated_typed(
            "session.enqueue_thread_turn",
            json!({
                "thread_id": thread_id,
                "prompt": prompt,
                "attachments": attachments,
            }),
        )
        .await
    }

    async fn edit_queued_turn(
        &self,
        thread_id: &str,
        queue_id: &str,
        prompt: &str,
    ) -> Result<(), EngineError> {
        self.call_dedicated(
            "session.edit_queued_turn",
            json!({
                "thread_id": thread_id,
                "queue_id": queue_id,
                "prompt": prompt,
            }),
        )
        .await
        .map(|_| ())
    }

    async fn remove_queued_turn(
        &self,
        thread_id: &str,
        queue_id: &str,
    ) -> Result<RemovedQueuedTurn, EngineError> {
        self.call_dedicated_typed(
            "session.remove_queued_turn",
            json!({
                "thread_id": thread_id,
                "queue_id": queue_id,
            }),
        )
        .await
    }

    async fn resume_turn_queue(&self, thread_id: &str) -> Result<(), EngineError> {
        self.call_dedicated("session.resume_turn_queue", json!({"thread_id": thread_id}))
            .await
            .map(|_| ())
    }

    async fn steer_thread_turn(
        &self,
        thread_id: &str,
        prompt: &str,
        attachments: &[ImageAttachment],
    ) -> Result<EnqueueTurnResult, EngineError> {
        self.call_dedicated_typed(
            "session.steer_thread_turn",
            json!({
                "thread_id": thread_id,
                "prompt": prompt,
                "attachments": attachments,
            }),
        )
        .await
    }

    async fn list_turn_queues(&self) -> Result<Vec<ThreadQueueSnapshot>, EngineError> {
        self.call_dedicated_typed("session.list_turn_queues", json!({}))
            .await
    }

    async fn resolve_permission(
        &self,
        decision: PermissionDecisionPayload,
    ) -> Result<EngineEvent, EngineError> {
        self.call_dedicated_typed("permissions.resolve", to_json(&decision)?)
            .await
    }

    async fn cancel_turn(&self, thread_id: &str) -> Result<(), EngineError> {
        self.call_dedicated("session.cancel", json!({"thread_id": thread_id}))
            .await
            .map(|_| ())
    }

    async fn agent_metadata(&self) -> Result<Vec<AgentMetaEntry>, EngineError> {
        self.call_typed("session.agent_metadata", json!({})).await
    }

    async fn agent_options(&self, thread_id: &str) -> Result<AgentOptionsSnapshot, EngineError> {
        self.call_dedicated_typed("session.agent_options", json!({"thread_id": thread_id}))
            .await
    }

    async fn set_agent_config(
        &self,
        thread_id: &str,
        config_id: &str,
        value: &str,
        set_default: bool,
    ) -> Result<AgentOptionsSnapshot, EngineError> {
        self.call_dedicated_typed(
            "session.set_agent_config",
            json!({
                "thread_id": thread_id,
                "config_id": config_id,
                "value": value,
                "set_default": set_default,
            }),
        )
        .await
    }

    async fn list_agent_providers(&self) -> Result<Vec<AgentProviderInfo>, EngineError> {
        self.call_dedicated_typed("session.list_agent_providers", json!({}))
            .await
    }

    async fn switch_thread_provider(
        &self,
        thread_id: &str,
        provider: &str,
    ) -> Result<String, EngineError> {
        let val = self
            .call_dedicated(
                "session.switch_thread_provider",
                json!({"thread_id": thread_id, "provider": provider}),
            )
            .await?;
        val.get("provider")
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| EngineError::Protocol("response missing provider".into()))
    }

    async fn submit_side_question(
        &self,
        thread_id: Option<&str>,
        question_id: Option<&str>,
        prompt: &str,
        mode: SideQuestionContextMode,
        acp_session_id: Option<&str>,
    ) -> Result<SideQuestionDispatchResult, EngineError> {
        let mut params = serde_json::Map::new();
        params.insert("prompt".to_string(), json!(prompt));
        params.insert("context_mode".to_string(), to_json(&mode)?);
        if let Some(tid) = thread_id {
            params.insert("thread_id".to_string(), json!(tid));
        }
        if let Some(qid) = question_id {
            params.insert("question_id".to_string(), json!(qid));
        }
        if let Some(sid) = acp_session_id {
            params.insert("acp_session_id".to_string(), json!(sid));
        }
        self.call_dedicated_typed("session.side_question", Value::Object(params))
            .await
    }

    async fn close_side_question(
        &self,
        thread_id: Option<&str>,
        acp_session_id: &str,
    ) -> Result<(), EngineError> {
        let mut params = serde_json::Map::new();
        params.insert("acp_session_id".to_string(), json!(acp_session_id));
        if let Some(tid) = thread_id {
            params.insert("thread_id".to_string(), json!(tid));
        }
        self.call_dedicated("session.close_side_question", Value::Object(params))
            .await
            .map(|_| ())
    }

    async fn provider_quota(
        &self,
        thread_id: Option<&str>,
    ) -> Result<Option<ProviderQuotaSnapshot>, EngineError> {
        let mut params = serde_json::Map::new();
        if let Some(tid) = thread_id {
            params.insert("thread_id".to_string(), json!(tid));
        }
        self.call_dedicated_typed("session.provider_quota", Value::Object(params))
            .await
    }

    async fn list_subagents(&self) -> Result<HashMap<String, Vec<SubagentSnapshot>>, EngineError> {
        self.call_dedicated_typed("session.list_subagents", json!({}))
            .await
    }

    async fn subagent_transcript(
        &self,
        thread_id: &str,
        subagent_id: &str,
    ) -> Result<Option<SubagentTranscriptSnapshot>, EngineError> {
        self.call_dedicated_typed(
            "session.subagent_transcript",
            json!({
                "thread_id": thread_id,
                "subagent_id": subagent_id,
            }),
        )
        .await
    }

    async fn dismiss_subagent(
        &self,
        thread_id: &str,
        subagent_id: &str,
    ) -> Result<bool, EngineError> {
        let value: serde_json::Value = self
            .call_dedicated_typed(
                "session.dismiss_subagent",
                json!({"thread_id": thread_id, "subagent_id": subagent_id}),
            )
            .await?;
        Ok(value
            .get("dismissed")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false))
    }

    async fn dismiss_terminal_subagents(&self, thread_id: &str) -> Result<usize, EngineError> {
        let value: serde_json::Value = self
            .call_dedicated_typed(
                "session.dismiss_terminal_subagents",
                json!({"thread_id": thread_id}),
            )
            .await?;
        let count = value
            .get("dismissed_count")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0);
        Ok(usize::try_from(count).unwrap_or(usize::MAX))
    }

    async fn list_execution_spans(
        &self,
        thread_id: &str,
    ) -> Result<Vec<ExecutionSpan>, EngineError> {
        self.call_dedicated_typed("session.execution_spans", json!({"thread_id": thread_id}))
            .await
    }
}

#[async_trait]
impl ShellUseCasePort for UnixSocketEngineClient {
    async fn run_shell_command(
        &self,
        thread_id: &str,
        command: &str,
    ) -> Result<ShellCommandResult, EngineError> {
        self.call_dedicated_typed(
            "session.shell",
            json!({"thread_id": thread_id, "command": command}),
        )
        .await
    }
}

#[async_trait]
impl TerminalPtyUseCasePort for UnixSocketEngineClient {
    async fn create_terminal(
        &self,
        parent_thread_id: Option<&str>,
        title: Option<&str>,
        cwd: Option<&str>,
        rows: u16,
        cols: u16,
    ) -> Result<ThreadSummary, EngineError> {
        let mut params = serde_json::Map::new();
        if let Some(pid) = parent_thread_id {
            params.insert("parent_thread_id".to_string(), json!(pid));
        }
        if let Some(t) = title {
            params.insert("title".to_string(), json!(t));
        }
        if let Some(dir) = cwd {
            params.insert("cwd".to_string(), json!(dir));
        }
        params.insert("rows".to_string(), json!(rows));
        params.insert("cols".to_string(), json!(cols));
        self.call_dedicated_typed("session.create_terminal", Value::Object(params))
            .await
    }

    async fn pty_write(&self, thread_id: &str, bytes: Vec<u8>) -> Result<(), EngineError> {
        self.call_pty_write(thread_id, &bytes).await
    }

    async fn pty_resize(&self, thread_id: &str, rows: u16, cols: u16) -> Result<(), EngineError> {
        self.call_dedicated(
            "session.pty_resize",
            json!({"thread_id": thread_id, "rows": rows, "cols": cols}),
        )
        .await
        .map(|_| ())
    }

    async fn pty_snapshot(
        &self,
        thread_id: &str,
        rows: u16,
        cols: u16,
    ) -> Result<PtyScreenSnapshot, EngineError> {
        self.call_dedicated_typed(
            "session.pty_snapshot",
            json!({"thread_id": thread_id, "rows": rows, "cols": cols}),
        )
        .await
    }

    async fn pty_scroll(
        &self,
        thread_id: &str,
        delta: isize,
    ) -> Result<PtyScreenSnapshot, EngineError> {
        self.call_dedicated_typed(
            "session.pty_scroll",
            json!({"thread_id": thread_id, "delta": delta}),
        )
        .await
    }

    async fn pty_restart(
        &self,
        thread_id: &str,
        rows: u16,
        cols: u16,
    ) -> Result<PtyScreenSnapshot, EngineError> {
        self.call_dedicated_typed(
            "session.pty_restart",
            json!({"thread_id": thread_id, "rows": rows, "cols": cols}),
        )
        .await
    }
}

#[async_trait]
impl WorktreeUseCasePort for UnixSocketEngineClient {
    async fn ensure_thread_worktree(&self, thread_id: &str) -> Result<String, EngineError> {
        let val = self
            .call_dedicated(
                "session.ensure_thread_worktree",
                json!({"thread_id": thread_id}),
            )
            .await?;
        val.get("cwd")
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| EngineError::Protocol("response missing cwd".into()))
    }

    async fn list_worktrees(&self) -> Result<Vec<WorktreeEntry>, EngineError> {
        self.call_dedicated_typed("session.list_worktrees", json!({}))
            .await
    }

    async fn switch_thread_worktree(
        &self,
        thread_id: &str,
        target_path: &str,
    ) -> Result<String, EngineError> {
        let val = self
            .call_dedicated(
                "session.switch_thread_worktree",
                json!({"thread_id": thread_id, "target_path": target_path}),
            )
            .await?;
        val.get("cwd")
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| EngineError::Protocol("response missing cwd".into()))
    }

    async fn remove_worktree(&self, path: &str, force: bool) -> Result<(), EngineError> {
        self.call_dedicated(
            "session.remove_worktree",
            json!({"path": path, "force": force}),
        )
        .await
        .map(|_| ())
    }

    async fn worktree_diff_preview(&self, path: &str) -> Result<String, EngineError> {
        let val = self
            .call_dedicated("session.worktree_diff_preview", json!({"path": path}))
            .await?;
        val.get("diff")
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| EngineError::Protocol("response missing diff".into()))
    }

    async fn worktree_diff_stats(
        &self,
        thread_ids: Option<&[String]>,
    ) -> Result<Vec<WorktreeDiffStat>, EngineError> {
        let mut params = serde_json::Map::new();
        if let Some(ids) = thread_ids {
            params.insert("thread_ids".to_string(), json!(ids));
        }
        self.call_dedicated_typed("session.worktree_diff_stats", Value::Object(params))
            .await
    }

    async fn prune_worktrees(&self) -> Result<String, EngineError> {
        let val = self
            .call_dedicated("session.prune_worktrees", json!({}))
            .await?;
        val.get("summary")
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| EngineError::Protocol("response missing summary".into()))
    }
}

#[async_trait]
impl AutocompleteContextPort for UnixSocketEngineClient {
    async fn list_recent_user_prompts(&self, limit: usize) -> Result<Vec<String>, EngineError> {
        self.call_dedicated_typed("session.list_recent_prompts", json!({"limit": limit}))
            .await
    }

    async fn list_workspace_files(&self, root: Option<&str>) -> Result<Vec<String>, EngineError> {
        let mut params = serde_json::Map::new();
        if let Some(root) = root {
            params.insert("root".to_string(), json!(root));
        }
        self.call_dedicated_typed("session.list_workspace_files", Value::Object(params))
            .await
    }
}

#[async_trait]
impl EngineEventPort for UnixSocketEngineClient {
    async fn ping(&self) -> Result<(), EngineError> {
        self.call("session.ping", json!({})).await.map(|_| ())
    }

    async fn subscribe_events(
        &self,
    ) -> Result<Option<mpsc::Receiver<EngineStreamEvent>>, EngineError> {
        let Some((reader, writer)) = reconnect::connect_event_stream(&self.socket_path).await?
        else {
            return Ok(None);
        };
        Ok(Some(reconnect::spawn_event_stream_with_reconnect(
            self.socket_path.clone(),
            reader,
            writer,
        )))
    }

    async fn set_tool_approval_policy(&self, mode: &str) -> Result<(), EngineError> {
        self.call_dedicated("policy.set_approval_mode", json!({"mode": mode}))
            .await
            .map(|_| ())
    }
}
