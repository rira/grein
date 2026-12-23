use std::collections::HashMap;
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex};

use super::stream_bridge::spawn_event_bridge;
use super::turn_error_dedup::{dispatch_turn_via_guard, TurnErrorDedup};
use crate::engine::{EngineError, GreinEngine, PermissionDecisionPayload};
use grein_core::port::dto::ExecutionSpan;
use grein_core::port::outbound::PreferenceRepository;
use grein_tui::engine_port::{
    AgentOptionsSnapshot, AgentProviderInfo, AgentSessionListResult, CreateSnapshotRequest,
    EnqueueTurnResult, HydratedSession, HydratedThread, ProfileSummary, ProviderQuotaSnapshot,
    PtyScreenSnapshot, RaceId, RaceSnapshot, RemovedQueuedTurn, ResolveRaceWinnerRequest,
    ResolveRaceWinnerResult, RestoreSnapshotRequest, RestoreSnapshotResult, RewindAndForkRequest,
    RewindAndForkResult, SideQuestionContextMode, SideQuestionDispatchResult, SnapshotDiffSummary,
    SnapshotId, StartRaceRequest, SubagentSnapshot, SubagentTranscriptSnapshot, ThreadMeta,
    TuiEngineEvent, TuiEnginePort, UserPreferencesSnapshot, WorkspaceSnapshot, WorktreeDiffStat,
    WorktreeEntry,
};
use tokio::sync::{mpsc, Mutex};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InitialSessionMode {
    Terminal,
    Agent,
}

/// Adapts an engine client (any [`GreinEngine`]) to [`TuiEnginePort`].
pub struct EngineClientPort<E> {
    pub(super) client: E,
    pub(super) prefs: Arc<dyn PreferenceRepository>,
    pub(super) initial_mode: InitialSessionMode,
    pub(super) events_tx: mpsc::UnboundedSender<TuiEngineEvent>,
    pub(super) events_rx: Mutex<Option<mpsc::UnboundedReceiver<TuiEngineEvent>>>,
    pub(super) has_live_stream: Arc<AtomicBool>,
    pub(super) turn_dedup: Arc<TurnErrorDedup>,
    pub(super) initial_active_thread_id: StdMutex<Option<String>>,
    pub(super) initial_cwd: StdMutex<Option<String>>,
}

impl<E> EngineClientPort<E> {
    #[cfg(test)]
    pub(super) fn new(client: E) -> Self {
        Self::new_with_mode(client, InitialSessionMode::Agent)
    }

    pub fn new_with_mode(client: E, initial_mode: InitialSessionMode) -> Self {
        Self::new_with_mode_and_prefs(
            client,
            initial_mode,
            Arc::new(super::LazyPrefsRepository::from_env()),
        )
    }

    pub fn new_with_mode_and_prefs(
        client: E,
        initial_mode: InitialSessionMode,
        prefs: Arc<dyn PreferenceRepository>,
    ) -> Self {
        let (events_tx, events_rx) = mpsc::unbounded_channel();
        Self {
            client,
            prefs,
            initial_mode,
            events_tx,
            events_rx: Mutex::new(Some(events_rx)),
            has_live_stream: Arc::new(AtomicBool::new(false)),
            turn_dedup: Arc::new(TurnErrorDedup::default()),
            initial_active_thread_id: StdMutex::new(None),
            initial_cwd: StdMutex::new(None),
        }
    }

    pub(super) fn emit(&self, event: TuiEngineEvent) {
        let _ = self.events_tx.send(event);
    }
}

impl<E: GreinEngine> EngineClientPort<E> {
    pub async fn create_group(
        &self,
        title: Option<&str>,
        parent_thread_id: Option<&str>,
    ) -> io::Result<HydratedThread> {
        let cwd = if parent_thread_id.map(str::trim).is_none_or(str::is_empty) {
            self.get_initial_cwd()
        } else {
            None
        };
        let created = match self
            .client
            .create_group_in_cwd(title, parent_thread_id, cwd.as_deref())
            .await
        {
            Ok(created) => created,
            Err(err) if is_unsupported_engine_error(&err) => self
                .client
                .create_group(title, parent_thread_id)
                .await
                .map_err(to_io)?,
            Err(err) => return Err(to_io(err)),
        };
        Ok(self.finish_created_root(created).await)
    }

    #[allow(dead_code)]
    pub(crate) async fn fetch_execution_spans(
        &self,
        thread_id: &str,
    ) -> io::Result<Vec<ExecutionSpan>> {
        match self.client.list_execution_spans(thread_id).await {
            Ok(spans) => Ok(spans),
            Err(err) if is_unsupported_engine_error(&err) => Ok(Vec::new()),
            Err(err) => Err(to_io(err)),
        }
    }

    pub(super) async fn dispatch_turn_via_guard<F, Fut>(
        &self,
        thread_id: &str,
        op: F,
    ) -> io::Result<()>
    where
        F: FnOnce() -> Fut,
        Fut: std::future::Future<Output = Result<(), EngineError>>,
    {
        dispatch_turn_via_guard(self, &self.has_live_stream, thread_id, op).await
    }
}

pub(super) fn is_unsupported_engine_error(err: &EngineError) -> bool {
    match err {
        EngineError::Protocol(msg) => {
            let lower = msg.to_ascii_lowercase();
            lower.contains("-32601")
                || lower.contains("method not found")
                || lower.contains("not supported")
                || lower.contains("unsupported")
                || lower.contains("unimplemented")
                || lower.contains("unknown method")
        }
        _ => false,
    }
}

pub(super) fn to_io<E: std::fmt::Display>(err: E) -> io::Error {
    io::Error::other(err.to_string())
}

#[async_trait::async_trait]
impl<E> TuiEnginePort for EngineClientPort<E>
where
    E: GreinEngine + Send + Sync + 'static,
{
    async fn hydrate_session(&self) -> io::Result<HydratedSession> {
        self.hydrate_session_impl().await
    }

    async fn send_turn(&self, thread_id: &str, prompt: &str) -> io::Result<()> {
        self.dispatch_turn_via_guard(thread_id, || async {
            self.client
                .send_turn_for_thread(thread_id, prompt)
                .await
                .map(|_| ())
        })
        .await
    }

    async fn fork_thread(&self, thread_id: &str, anchor_id: &str) -> io::Result<String> {
        self.fork_thread_impl(thread_id, anchor_id).await
    }

    async fn fork_branch(
        &self,
        source_thread_id: &str,
        title: Option<&str>,
    ) -> io::Result<HydratedThread> {
        self.fork_branch_with_provider_impl(source_thread_id, title, None)
            .await
    }

    async fn fork_branch_with_provider(
        &self,
        source_thread_id: &str,
        title: Option<&str>,
        agent_provider: Option<&str>,
    ) -> io::Result<HydratedThread> {
        self.fork_branch_with_provider_impl(source_thread_id, title, agent_provider)
            .await
    }

    async fn create_root(&self, title: Option<&str>) -> io::Result<HydratedThread> {
        self.create_root_in_cwd(title, None).await
    }

    async fn create_root_in_cwd(
        &self,
        title: Option<&str>,
        cwd: Option<&str>,
    ) -> io::Result<HydratedThread> {
        self.create_root_with_profile_impl(title, cwd, None).await
    }

    async fn create_root_with_profile(
        &self,
        title: Option<&str>,
        cwd: Option<&str>,
        profile_id: Option<&str>,
    ) -> io::Result<HydratedThread> {
        self.create_root_with_profile_impl(title, cwd, profile_id)
            .await
    }

    async fn list_profiles(&self) -> io::Result<Vec<ProfileSummary>> {
        self.list_profiles_impl().await
    }

    async fn set_default_profile(&self, profile_id: &str) -> io::Result<()> {
        self.set_default_profile_impl(profile_id).await
    }

    async fn create_agent_thread(
        &self,
        title: Option<&str>,
        cwd: Option<&str>,
        parent_thread_id: Option<&str>,
        agent_provider: Option<&str>,
    ) -> io::Result<HydratedThread> {
        self.create_agent_thread_impl(title, cwd, parent_thread_id, agent_provider)
            .await
    }

    async fn create_group(
        &self,
        title: Option<&str>,
        parent_thread_id: Option<&str>,
    ) -> io::Result<HydratedThread> {
        EngineClientPort::create_group(self, title, parent_thread_id).await
    }

    async fn list_agent_providers(&self) -> io::Result<Vec<AgentProviderInfo>> {
        self.list_agent_providers_impl().await
    }

    async fn switch_thread_provider(&self, thread_id: &str, provider: &str) -> io::Result<String> {
        self.switch_thread_provider_impl(thread_id, provider).await
    }

    async fn list_agent_sessions(
        &self,
        thread_id: &str,
        cwd: Option<&str>,
    ) -> io::Result<AgentSessionListResult> {
        self.list_agent_sessions_impl(thread_id, cwd).await
    }

    async fn resume_agent_session(
        &self,
        thread_id: &str,
        session_id: &str,
        cwd: Option<&str>,
        title: Option<&str>,
    ) -> io::Result<HydratedThread> {
        self.resume_agent_session_impl(thread_id, session_id, cwd, title)
            .await
    }

    async fn reset_thread_session(&self, thread_id: &str) -> io::Result<()> {
        EngineClientPort::reset_thread_session(self, thread_id).await
    }

    async fn set_thread_cwd(&self, thread_id: &str, cwd: &str) -> io::Result<String> {
        EngineClientPort::set_thread_cwd(self, thread_id, cwd).await
    }

    async fn send_turn_with_attachments(
        &self,
        thread_id: &str,
        prompt: &str,
        attachments: &[grein_core::ImageAttachment],
    ) -> io::Result<()> {
        EngineClientPort::send_turn_with_attachments(self, thread_id, prompt, attachments).await
    }

    async fn enqueue_thread_turn(
        &self,
        thread_id: &str,
        prompt: &str,
        attachments: &[grein_core::ImageAttachment],
    ) -> io::Result<EnqueueTurnResult> {
        match self
            .client
            .enqueue_thread_turn(thread_id, prompt, attachments)
            .await
        {
            Ok(res) => Ok(res),
            Err(err) if is_unsupported_engine_error(&err) => {
                EngineClientPort::send_turn_with_attachments(self, thread_id, prompt, attachments)
                    .await?;
                Ok(EnqueueTurnResult {
                    queue_id: String::new(),
                    started: true,
                })
            }
            Err(err) => Err(to_io(err)),
        }
    }

    async fn edit_queued_turn(
        &self,
        thread_id: &str,
        queue_id: &str,
        prompt: &str,
    ) -> io::Result<()> {
        self.client
            .edit_queued_turn(thread_id, queue_id, prompt)
            .await
            .map_err(to_io)
    }

    async fn remove_queued_turn(
        &self,
        thread_id: &str,
        queue_id: &str,
    ) -> io::Result<RemovedQueuedTurn> {
        self.client
            .remove_queued_turn(thread_id, queue_id)
            .await
            .map_err(to_io)
    }

    async fn resume_turn_queue(&self, thread_id: &str) -> io::Result<()> {
        self.client.resume_turn_queue(thread_id).await.map_err(to_io)
    }

    async fn steer_thread_turn(
        &self,
        thread_id: &str,
        prompt: &str,
        attachments: &[grein_core::ImageAttachment],
    ) -> io::Result<EnqueueTurnResult> {
        self.client
            .steer_thread_turn(thread_id, prompt, attachments)
            .await
            .map_err(to_io)
    }

    async fn submit_side_question(
        &self,
        thread_id: Option<&str>,
        question_id: Option<&str>,
        prompt: &str,
        mode: SideQuestionContextMode,
        acp_session_id: Option<&str>,
    ) -> io::Result<SideQuestionDispatchResult> {
        self.client
            .submit_side_question(thread_id, question_id, prompt, mode, acp_session_id)
            .await
            .map_err(to_io)
    }

    async fn close_side_question(
        &self,
        thread_id: Option<&str>,
        acp_session_id: &str,
    ) -> io::Result<()> {
        self.client
            .close_side_question(thread_id, acp_session_id)
            .await
            .map_err(to_io)
    }

    async fn provider_quota(
        &self,
        thread_id: Option<&str>,
    ) -> io::Result<Option<ProviderQuotaSnapshot>> {
        match self.client.provider_quota(thread_id).await {
            Ok(quota) => Ok(quota),
            Err(err) if is_unsupported_engine_error(&err) => Ok(None),
            Err(err) => Err(to_io(err)),
        }
    }

    async fn list_subagents(&self) -> io::Result<HashMap<String, Vec<SubagentSnapshot>>> {
        match self.client.list_subagents().await {
            Ok(map) => Ok(map),
            Err(err) if is_unsupported_engine_error(&err) => Ok(HashMap::new()),
            Err(err) => Err(to_io(err)),
        }
    }

    async fn subagent_transcript(
        &self,
        thread_id: &str,
        subagent_id: &str,
    ) -> io::Result<Option<SubagentTranscriptSnapshot>> {
        match self
            .client
            .subagent_transcript(thread_id, subagent_id)
            .await
        {
            Ok(snap) => Ok(snap),
            Err(err) if is_unsupported_engine_error(&err) => Ok(None),
            Err(err) => Err(to_io(err)),
        }
    }

    async fn dismiss_subagent(&self, thread_id: &str, subagent_id: &str) -> io::Result<bool> {
        match self.client.dismiss_subagent(thread_id, subagent_id).await {
            Ok(dismissed) => Ok(dismissed),
            Err(err) if is_unsupported_engine_error(&err) => Ok(false),
            Err(err) => Err(to_io(err)),
        }
    }

    async fn dismiss_terminal_subagents(&self, thread_id: &str) -> io::Result<usize> {
        match self.client.dismiss_terminal_subagents(thread_id).await {
            Ok(count) => Ok(count),
            Err(err) if is_unsupported_engine_error(&err) => Ok(0),
            Err(err) => Err(to_io(err)),
        }
    }

    async fn list_execution_spans(&self, thread_id: &str) -> io::Result<Vec<grein_core::ExecutionSpan>> {
        self.fetch_execution_spans(thread_id).await
    }

    async fn rename_thread(&self, thread_id: &str, title: &str) -> io::Result<()> {
        let renamed = self
            .client
            .rename_thread(thread_id, title)
            .await
            .map_err(to_io)?;
        if !self.has_live_stream.load(Ordering::SeqCst) {
            self.emit(TuiEngineEvent::ThreadCustomNameUpdated {
                thread_id: renamed.thread_id,
                custom_name: renamed.custom_name,
            });
        }
        Ok(())
    }

    async fn merge_thread(&self, source_id: &str, target_id: &str) -> io::Result<()> {
        self.merge_thread_with_summary(source_id, target_id, None)
            .await
    }

    async fn merge_thread_with_summary(
        &self,
        source_id: &str,
        target_id: &str,
        summary: Option<&str>,
    ) -> io::Result<()> {
        self.merge_thread_with_summary_impl(source_id, target_id, summary)
            .await
    }

    async fn resolve_permission(&self, request_id: &str, approved: bool) -> io::Result<()> {
        self.resolve_permission_payload(PermissionDecisionPayload::simple(request_id, approved))
            .await
    }

    async fn resolve_permission_decision(
        &self,
        payload: PermissionDecisionPayload,
    ) -> io::Result<()> {
        self.resolve_permission_payload(payload).await
    }

    async fn cancel_turn(&self, thread_id: &str) -> io::Result<()> {
        self.client.cancel_turn(thread_id).await.map_err(to_io)
    }

    async fn run_shell_command(&self, thread_id: &str, command: &str) -> io::Result<()> {
        let result = self
            .client
            .run_shell_command(thread_id, command)
            .await
            .map_err(to_io)?;
        if !self.has_live_stream.load(Ordering::SeqCst) {
            self.emit(TuiEngineEvent::ShellOutput {
                thread_id: thread_id.to_string(),
                command: result.command,
                stdout: result.stdout,
                stderr: result.stderr,
                exit_code: result.exit_code,
            });
        }
        Ok(())
    }

    async fn delete_thread(&self, thread_id: &str) -> Result<String, String> {
        self.client
            .delete_thread(thread_id)
            .await
            .map_err(|e| e.to_string())
    }

    async fn thread_metadata(&self) -> Result<Vec<ThreadMeta>, String> {
        self.client.thread_metadata().await.map_err(|e| {
            let msg = e.to_string();
            self.emit(TuiEngineEvent::Error {
                message: msg.clone(),
            });
            msg
        })
    }

    async fn agent_options(&self, thread_id: &str) -> io::Result<AgentOptionsSnapshot> {
        self.client.agent_options(thread_id).await.map_err(to_io)
    }

    async fn set_agent_config(
        &self,
        thread_id: &str,
        config_id: &str,
        value: &str,
        set_default: bool,
    ) -> io::Result<AgentOptionsSnapshot> {
        let snapshot = self
            .client
            .set_agent_config(thread_id, config_id, value, set_default)
            .await
            .map_err(to_io)?;
        if !self.has_live_stream.load(Ordering::SeqCst) {
            self.emit(TuiEngineEvent::AgentConfigUpdated {
                thread_id: snapshot.thread_id.clone(),
                config_options: snapshot.config_options.clone(),
            });
        }
        Ok(snapshot)
    }

    async fn create_terminal(
        &self,
        parent_thread_id: Option<&str>,
        title: Option<&str>,
        cwd: Option<&str>,
        rows: u16,
        cols: u16,
    ) -> io::Result<HydratedThread> {
        let effective_cwd = if parent_thread_id.map(str::trim).is_none_or(str::is_empty) {
            self.resolve_effective_cwd(cwd)
        } else {
            cwd.map(str::to_string)
        };
        let created = self
            .client
            .create_terminal(
                parent_thread_id,
                title,
                effective_cwd.as_deref(),
                rows,
                cols,
            )
            .await
            .map_err(to_io)?;
        let hydrated = HydratedThread {
            id: created.thread_id,
            title: created.title,
            custom_name: created.custom_name,
            agent_provider: created.agent_provider,
            status: created.status,
            turns: Vec::new(),
            ..HydratedThread::default()
        };
        if !self.has_live_stream.load(Ordering::SeqCst) {
            let _ = self.fetch_and_emit_thread_metadata().await;
            self.emit(TuiEngineEvent::ThreadCreated {
                thread: hydrated.clone(),
            });
        }
        Ok(hydrated)
    }

    async fn pty_write(&self, thread_id: &str, bytes: Vec<u8>) -> io::Result<()> {
        self.client.pty_write(thread_id, bytes).await.map_err(to_io)
    }

    async fn pty_resize(&self, thread_id: &str, rows: u16, cols: u16) -> io::Result<()> {
        self.client
            .pty_resize(thread_id, rows, cols)
            .await
            .map_err(to_io)
    }

    async fn pty_snapshot(
        &self,
        thread_id: &str,
        rows: u16,
        cols: u16,
    ) -> io::Result<PtyScreenSnapshot> {
        self.client
            .pty_snapshot(thread_id, rows, cols)
            .await
            .map_err(to_io)
    }

    async fn ensure_thread_worktree(&self, thread_id: &str) -> io::Result<String> {
        let cwd = self
            .client
            .ensure_thread_worktree(thread_id)
            .await
            .map_err(to_io)?;
        if !self.has_live_stream.load(Ordering::SeqCst) {
            let _ = self.fetch_and_emit_thread_metadata().await;
        }
        Ok(cwd)
    }

    async fn list_worktrees(&self) -> io::Result<Vec<WorktreeEntry>> {
        self.client.list_worktrees().await.map_err(to_io)
    }

    async fn switch_thread_worktree(
        &self,
        thread_id: &str,
        target_path: &str,
    ) -> io::Result<String> {
        let cwd = self
            .client
            .switch_thread_worktree(thread_id, target_path)
            .await
            .map_err(to_io)?;
        if !self.has_live_stream.load(Ordering::SeqCst) {
            let _ = self.fetch_and_emit_thread_metadata().await;
        }
        Ok(cwd)
    }

    async fn remove_worktree(&self, path: &str, force: bool) -> io::Result<()> {
        self.client
            .remove_worktree(path, force)
            .await
            .map_err(to_io)?;
        if !self.has_live_stream.load(Ordering::SeqCst) {
            let _ = self.fetch_and_emit_thread_metadata().await;
        }
        Ok(())
    }

    async fn worktree_diff_preview(&self, path: &str) -> io::Result<String> {
        self.client.worktree_diff_preview(path).await.map_err(to_io)
    }

    async fn worktree_diff_stats(
        &self,
        thread_ids: Option<&[String]>,
    ) -> Result<Vec<WorktreeDiffStat>, String> {
        match self.client.worktree_diff_stats(thread_ids).await {
            Ok(stats) => Ok(stats),
            Err(err) if is_unsupported_engine_error(&err) => Ok(Vec::new()),
            Err(err) => Err(err.to_string()),
        }
    }

    async fn prune_worktrees(&self) -> io::Result<String> {
        let summary = self.client.prune_worktrees().await.map_err(to_io)?;
        if !self.has_live_stream.load(Ordering::SeqCst) {
            let _ = self.fetch_and_emit_thread_metadata().await;
        }
        Ok(summary)
    }

    async fn load_preferences(&self) -> io::Result<UserPreferencesSnapshot> {
        self.load_preferences_impl().await
    }

    async fn save_theme_preference(&self, theme: &str) -> io::Result<()> {
        self.save_theme_preference_impl(theme).await
    }

    async fn save_theme_color_override(&self, token: &str, value: Option<&str>) -> io::Result<()> {
        self.save_theme_color_override_impl(token, value).await
    }

    async fn save_keybinding_preference(&self, action: &str, binding: &str) -> io::Result<()> {
        self.save_keybinding_preference_impl(action, binding).await
    }

    async fn remove_keybinding_preference(&self, action: &str) -> io::Result<()> {
        self.remove_keybinding_preference_impl(action).await
    }

    async fn save_ui_preference(&self, key: &str, value: &str) -> io::Result<()> {
        self.save_ui_preference_impl(key, value).await
    }

    async fn list_recent_user_prompts(&self, limit: usize) -> io::Result<Vec<String>> {
        match self.client.list_recent_user_prompts(limit).await {
            Ok(prompts) => Ok(prompts),
            Err(err) if is_unsupported_engine_error(&err) => Ok(Vec::new()),
            Err(err) => Err(to_io(err)),
        }
    }

    async fn list_workspace_files(&self, root: Option<&str>) -> io::Result<Vec<String>> {
        let effective_root = self.resolve_effective_cwd(root);
        match self
            .client
            .list_workspace_files(effective_root.as_deref())
            .await
        {
            Ok(files) => Ok(files),
            Err(err) if is_unsupported_engine_error(&err) => Ok(Vec::new()),
            Err(err) => Err(to_io(err)),
        }
    }

    async fn pty_scroll(&self, thread_id: &str, delta: isize) -> io::Result<PtyScreenSnapshot> {
        let snapshot = self
            .client
            .pty_scroll(thread_id, delta)
            .await
            .map_err(to_io)?;
        if !self.has_live_stream.load(Ordering::SeqCst) {
            self.emit(TuiEngineEvent::PtyScreenUpdated {
                thread_id: thread_id.to_string(),
                snapshot: snapshot.clone(),
            });
        }
        Ok(snapshot)
    }

    async fn pty_restart(
        &self,
        thread_id: &str,
        rows: u16,
        cols: u16,
    ) -> io::Result<PtyScreenSnapshot> {
        let snapshot = self
            .client
            .pty_restart(thread_id, rows, cols)
            .await
            .map_err(to_io)?;
        if !self.has_live_stream.load(Ordering::SeqCst) {
            let _ = self.fetch_and_emit_thread_metadata().await;
            self.emit(TuiEngineEvent::ThreadStatusChanged {
                thread_id: thread_id.to_string(),
                status: "idle".to_string(),
            });
            self.emit(TuiEngineEvent::PtyScreenUpdated {
                thread_id: thread_id.to_string(),
                snapshot: snapshot.clone(),
            });
        }
        Ok(snapshot)
    }

    async fn subscribe_events(&self) -> io::Result<mpsc::UnboundedReceiver<TuiEngineEvent>> {
        let rx = self
            .events_rx
            .lock()
            .await
            .take()
            .ok_or_else(|| io::Error::other("event stream already subscribed"))?;
        if let Some(engine_rx) = self.client.subscribe_events().await.map_err(to_io)? {
            self.has_live_stream.store(true, Ordering::SeqCst);
            spawn_event_bridge(
                engine_rx,
                self.events_tx.clone(),
                Arc::clone(&self.turn_dedup),
                Arc::clone(&self.has_live_stream),
            );
        }
        Ok(rx)
    }

    fn broadcasts_metadata_on_mutations(&self) -> bool {
        self.has_live_stream.load(Ordering::SeqCst)
    }

    async fn start_race(&self, req: StartRaceRequest) -> Result<RaceSnapshot, String> {
        self.start_race_impl(req).await
    }

    async fn list_races(&self) -> Result<Vec<RaceSnapshot>, String> {
        self.list_races_impl().await
    }

    async fn preflight_race_winner(
        &self,
        race_id: &RaceId,
        winner_thread_id: &str,
    ) -> Result<RaceSnapshot, String> {
        self.preflight_race_winner_impl(race_id, winner_thread_id)
            .await
    }

    async fn resolve_race_winner(
        &self,
        req: ResolveRaceWinnerRequest,
    ) -> Result<ResolveRaceWinnerResult, String> {
        self.resolve_race_winner_impl(req).await
    }

    async fn cancel_race(&self, race_id: &RaceId) -> Result<RaceSnapshot, String> {
        self.cancel_race_impl(race_id).await
    }

    async fn list_snapshots(&self, thread_id: Option<&str>) -> Result<Vec<WorkspaceSnapshot>, String> {
        self.list_snapshots_impl(thread_id).await
    }

    async fn create_snapshot(&self, req: CreateSnapshotRequest) -> Result<WorkspaceSnapshot, String> {
        self.create_snapshot_impl(req).await
    }

    async fn snapshot_diff(
        &self,
        snapshot_id: &SnapshotId,
        compare_to: Option<&SnapshotId>,
    ) -> Result<SnapshotDiffSummary, String> {
        self.snapshot_diff_impl(snapshot_id, compare_to).await
    }

    async fn rewind_and_fork_snapshot(
        &self,
        req: RewindAndForkRequest,
    ) -> Result<RewindAndForkResult, String> {
        self.rewind_and_fork_snapshot_impl(req).await
    }

    async fn restore_snapshot(
        &self,
        req: RestoreSnapshotRequest,
    ) -> Result<RestoreSnapshotResult, String> {
        self.restore_snapshot_impl(req).await
    }

    async fn set_snapshot_pinned(
        &self,
        snapshot_id: &SnapshotId,
        pinned: bool,
    ) -> Result<bool, String> {
        self.set_snapshot_pinned_impl(snapshot_id, pinned).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::{
        AgentSessionPort, AgentTurnPort, AutocompleteContextPort, EngineEvent, EngineEventPort,
        PermissionDecisionPayload, ProfileUseCasePort, ServerInfoPort, SessionSnapshot,
        ShellCommandResult, ShellUseCasePort, TerminalPtyUseCasePort, ThreadSummary,
        ThreadUseCasePort, TranscriptEntry, TurnDispatchResult, WorktreeUseCasePort,
    };

    struct QuotaErrorEngine(fn() -> EngineError);

    #[async_trait::async_trait]
    impl ThreadUseCasePort for QuotaErrorEngine {
        async fn ensure_main_thread(&self) -> Result<ThreadSummary, EngineError> { unreachable!() }
        async fn fork_thread(&self, _: Option<&str>) -> Result<ThreadSummary, EngineError> { unreachable!() }
        async fn fork_thread_with_title(&self, _: Option<&str>, _: Option<&str>) -> Result<ThreadSummary, EngineError> { unreachable!() }
        async fn create_root_thread(&self, _: Option<&str>) -> Result<ThreadSummary, EngineError> { unreachable!() }
        async fn rename_thread(&self, _: &str, _: &str) -> Result<ThreadSummary, EngineError> { unreachable!() }
        async fn list_threads(&self) -> Result<Vec<ThreadSummary>, EngineError> { Ok(Vec::new()) }
        async fn get_transcript(&self) -> Result<Vec<TranscriptEntry>, EngineError> { Ok(Vec::new()) }
        async fn get_thread_transcript(&self, _: &str) -> Result<Vec<TranscriptEntry>, EngineError> { Ok(Vec::new()) }
        async fn merge_thread(&self, _: &str) -> Result<ThreadSummary, EngineError> { unreachable!() }
        async fn merge_thread_with_summary(&self, _: &str, _: Option<&str>, _: Option<&str>) -> Result<ThreadSummary, EngineError> { unreachable!() }
        async fn snapshot(&self) -> Result<SessionSnapshot, EngineError> { unreachable!() }
    }

    #[async_trait::async_trait]
    impl AgentTurnPort for QuotaErrorEngine {
        async fn send_turn(&self, _: &str) -> Result<TurnDispatchResult, EngineError> { unreachable!() }
        async fn send_turn_for_thread(&self, _: &str, _: &str) -> Result<TurnDispatchResult, EngineError> { unreachable!() }
        async fn resolve_permission(&self, _: PermissionDecisionPayload) -> Result<EngineEvent, EngineError> { unreachable!() }
        async fn cancel_turn(&self, _: &str) -> Result<(), EngineError> { Ok(()) }
        async fn provider_quota(&self, _: Option<&str>) -> Result<Option<ProviderQuotaSnapshot>, EngineError> {
            Err((self.0)())
        }
    }

    #[async_trait::async_trait]
    impl ShellUseCasePort for QuotaErrorEngine {
        async fn run_shell_command(&self, _: &str, _: &str) -> Result<ShellCommandResult, EngineError> { unreachable!() }
    }
    impl ProfileUseCasePort for QuotaErrorEngine {}
    impl ServerInfoPort for QuotaErrorEngine {}
    impl AgentSessionPort for QuotaErrorEngine {}
    impl TerminalPtyUseCasePort for QuotaErrorEngine {}
    impl WorktreeUseCasePort for QuotaErrorEngine {}
    impl crate::engine::RaceUseCasePort for QuotaErrorEngine {}
    impl crate::engine::SnapshotUseCasePort for QuotaErrorEngine {}
    impl AutocompleteContextPort for QuotaErrorEngine {}
    #[async_trait::async_trait]
    impl EngineEventPort for QuotaErrorEngine {
        async fn ping(&self) -> Result<(), EngineError> { Ok(()) }
    }

    #[tokio::test]
    async fn provider_quota_maps_unsupported_error_to_none_and_surfaces_transport_error() {
        let unsupported = EngineClientPort::new(QuotaErrorEngine(|| {
            EngineError::Protocol("running grein daemon is outdated (-32601 method not found)".into())
        }));
        assert_eq!(unsupported.provider_quota(None).await.expect("unsupported maps to None"), None);

        let transport = EngineClientPort::new(QuotaErrorEngine(|| {
            EngineError::Transport("agy usage --json timed out".into())
        }));
        let err = transport.provider_quota(None).await.expect_err("transport error preserved");
        assert!(err.to_string().contains("timed out"));
    }
}
