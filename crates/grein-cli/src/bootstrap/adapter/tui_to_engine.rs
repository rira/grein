use std::io;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant};

use crate::engine::{
    truncate_chars_with_ellipsis, EngineError, GreinEngine, PermissionDecisionPayload,
    ThreadSummary,
};
use grein_core::port::outbound::PreferenceRepository;
use grein_tui::engine_port::{
    AgentOptionsSnapshot, AgentProviderInfo, HydratedSession, HydratedThread, HydratedTurn,
    PtyScreenSnapshot, ThreadMeta, TuiEngineEvent, TuiEnginePort, UserPreferencesSnapshot,
    WorktreeEntry,
};
use tokio::sync::{mpsc, Mutex};

struct InFlightTurnGuard<'a> {
    in_flight_turns: &'a AtomicUsize,
    buffered_sync_errors: &'a StdMutex<Vec<String>>,
    events_tx: &'a mpsc::UnboundedSender<TuiEngineEvent>,
}

impl<'a> InFlightTurnGuard<'a> {
    fn acquire(
        in_flight_turns: &'a AtomicUsize,
        buffered_sync_errors: &'a StdMutex<Vec<String>>,
        events_tx: &'a mpsc::UnboundedSender<TuiEngineEvent>,
    ) -> Self {
        in_flight_turns.fetch_add(1, Ordering::SeqCst);
        Self {
            in_flight_turns,
            buffered_sync_errors,
            events_tx,
        }
    }
}

impl Drop for InFlightTurnGuard<'_> {
    fn drop(&mut self) {
        let remaining = self.in_flight_turns.fetch_sub(1, Ordering::SeqCst) - 1;
        if remaining == 0 {
            let leftover: Vec<String> = {
                let mut buf = self
                    .buffered_sync_errors
                    .lock()
                    .unwrap_or_else(|p| p.into_inner());
                std::mem::take(&mut *buf)
            };
            for msg in leftover {
                let _ = self.events_tx.send(TuiEngineEvent::Error { message: msg });
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InitialSessionMode {
    Terminal,
    Agent,
}

/// Adapts an engine client (any [`GreinEngine`]) to [`TuiEnginePort`].
pub struct EngineClientPort<E> {
    pub(super) client: E,
    prefs: Arc<dyn PreferenceRepository>,
    initial_mode: InitialSessionMode,
    events_tx: mpsc::UnboundedSender<TuiEngineEvent>,
    pub(super) events_rx: Mutex<Option<mpsc::UnboundedReceiver<TuiEngineEvent>>>,
    pub(super) has_live_stream: AtomicBool,
    pub(super) in_flight_turns: Arc<AtomicUsize>,
    buffered_sync_errors: Arc<StdMutex<Vec<String>>>,
    pub(super) suppressed_sync_errors: Arc<StdMutex<Vec<(String, Instant)>>>,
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
            has_live_stream: AtomicBool::new(false),
            in_flight_turns: Arc::new(AtomicUsize::new(0)),
            buffered_sync_errors: Arc::new(StdMutex::new(Vec::new())),
            suppressed_sync_errors: Arc::new(StdMutex::new(Vec::new())),
        }
    }

    pub(super) fn emit(&self, event: TuiEngineEvent) {
        let _ = self.events_tx.send(event);
    }
}

impl<E: GreinEngine> EngineClientPort<E> {
    pub(super) async fn load_hydrated_turns(&self, thread_id: &str) -> io::Result<Vec<HydratedTurn>> {
        let entries = self
            .client
            .get_thread_transcript(thread_id)
            .await
            .map_err(to_io)?;
        Ok(entries
            .into_iter()
            .map(|entry| HydratedTurn {
                id: entry.node_id,
                role: entry.role,
                content: entry.content,
            })
            .collect())
    }

    async fn hydrate_summaries(
        &self,
        summaries: Vec<ThreadSummary>,
    ) -> io::Result<Vec<HydratedThread>> {
        let mut threads = Vec::with_capacity(summaries.len());
        for summary in summaries {
            let turns = self.load_hydrated_turns(&summary.thread_id).await?;
            threads.push(HydratedThread {
                id: summary.thread_id,
                title: summary.title,
                custom_name: summary.custom_name,
                agent_provider: summary.agent_provider,
                turns,
            });
        }
        Ok(threads)
    }

    pub(super) async fn fetch_and_emit_thread_metadata(&self) -> Option<Vec<ThreadMeta>> {
        match self.client.thread_metadata().await {
            Ok(meta) => {
                if !meta.is_empty() {
                    self.emit(TuiEngineEvent::ThreadMetadataUpdated { meta: meta.clone() });
                }
                Some(meta)
            }
            Err(err) => {
                self.emit(TuiEngineEvent::Error {
                    message: err.to_string(),
                });
                None
            }
        }
    }

    pub async fn create_group(
        &self,
        title: Option<&str>,
        parent_thread_id: Option<&str>,
    ) -> io::Result<HydratedThread> {
        let created = self
            .client
            .create_group(title, parent_thread_id)
            .await
            .map_err(to_io)?;
        Ok(self.finish_created_root(created).await)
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
        if self.has_live_stream.load(Ordering::SeqCst) {
            let guard = InFlightTurnGuard::acquire(
                &self.in_flight_turns,
                &self.buffered_sync_errors,
                &self.events_tx,
            );
            let res = op().await;
            if let Err(ref err) = res {
                let err_msg = err.to_string();
                let consumed_from_buffer = {
                    let mut buf = self
                        .buffered_sync_errors
                        .lock()
                        .unwrap_or_else(|p| p.into_inner());
                    if let Some(pos) = buf.iter().position(|m| error_matches_sync(&err_msg, m)) {
                        buf.remove(pos);
                        true
                    } else {
                        false
                    }
                };
                if !consumed_from_buffer {
                    let mut sup = self
                        .suppressed_sync_errors
                        .lock()
                        .unwrap_or_else(|p| p.into_inner());
                    sup.push((err_msg, Instant::now()));
                }
            }
            drop(guard);
            res.map_err(to_io)?;
            return Ok(());
        }

        self.emit(TuiEngineEvent::ThreadStatusChanged {
            thread_id: thread_id.to_string(),
            status: "streaming".to_string(),
        });
        op().await.map_err(to_io)?;
        if let Some(last) = self
            .client
            .get_thread_transcript(thread_id)
            .await
            .map_err(to_io)?
            .pop()
        {
            if !last.role.eq_ignore_ascii_case("user") {
                self.emit(TuiEngineEvent::StreamChunk {
                    thread_id: thread_id.to_string(),
                    content: last.content,
                });
            }
        }
        self.emit(TuiEngineEvent::TurnCompleted {
            thread_id: thread_id.to_string(),
        });
        self.emit(TuiEngineEvent::ThreadStatusChanged {
            thread_id: thread_id.to_string(),
            status: "idle".to_string(),
        });
        Ok(())
    }

    pub(super) async fn finish_created_root(&self, created: ThreadSummary) -> HydratedThread {
        let hydrated = HydratedThread {
            id: created.thread_id,
            title: created.title,
            custom_name: created.custom_name,
            agent_provider: created.agent_provider,
            turns: Vec::new(),
        };
        if !self.has_live_stream.load(Ordering::SeqCst) {
            self.emit(TuiEngineEvent::ThreadCreated {
                thread: hydrated.clone(),
            });
            let _ = self.fetch_and_emit_thread_metadata().await;
        }
        hydrated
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

fn error_matches_sync(err_msg: &str, event_msg: &str) -> bool {
    !event_msg.is_empty() && (err_msg == event_msg || err_msg.ends_with(event_msg))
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
        let summaries = self.client.list_threads().await.map_err(to_io)?;
        let (mut active_thread_id, threads) = if !summaries.is_empty() {
            let threads = self.hydrate_summaries(summaries).await?;
            let active_thread_id = threads
                .first()
                .map(|t| t.id.clone())
                .unwrap_or_default();
            (active_thread_id, threads)
        } else {
            match self.initial_mode {
                InitialSessionMode::Terminal => {
                    let term = self
                        .client
                        .create_terminal(None, None, None, 24, 80)
                        .await
                        .map_err(to_io)?;
                    let hydrated = HydratedThread {
                        id: term.thread_id.clone(),
                        title: term.title,
                        custom_name: term.custom_name,
                        agent_provider: term.agent_provider,
                        turns: Vec::new(),
                    };
                    (term.thread_id, vec![hydrated])
                }
                InitialSessionMode::Agent => {
                    let main = self.client.ensure_main_thread().await.map_err(to_io)?;
                    let summaries = self.client.list_threads().await.map_err(to_io)?;
                    let mut threads = self.hydrate_summaries(summaries).await?;
                    if threads.is_empty() {
                        let turns = self.load_hydrated_turns(&main.thread_id).await?;
                        threads.push(HydratedThread {
                            id: main.thread_id.clone(),
                            title: main.title,
                            custom_name: main.custom_name,
                            agent_provider: main.agent_provider,
                            turns,
                        });
                    }
                    let active_thread_id = threads
                        .first()
                        .map(|t| t.id.clone())
                        .unwrap_or(main.thread_id);
                    (active_thread_id, threads)
                }
            }
        };
        if let Some(meta) = self.fetch_and_emit_thread_metadata().await {
            let group_ids: std::collections::HashSet<&str> = meta
                .iter()
                .filter(|m| m.kind == grein_core::model::ThreadKind::Group)
                .map(|m| m.thread_id.as_str())
                .collect();
            if group_ids.contains(active_thread_id.as_str()) {
                if let Some(non_group) = threads.iter().find(|t| !group_ids.contains(t.id.as_str()))
                {
                    active_thread_id = non_group.id.clone();
                }
            }
        }
        if let Ok(agent_metas) = self.client.agent_metadata().await {
            for entry in agent_metas {
                if entry.model.is_some() || entry.mode.is_some() || entry.effort.is_some() {
                    self.emit(TuiEngineEvent::AgentMetaUpdated {
                        thread_id: entry.thread_id.clone(),
                        model: entry.model,
                        mode: entry.mode,
                        effort: entry.effort,
                    });
                }
                if !entry.config_options.is_empty() {
                    self.emit(TuiEngineEvent::AgentConfigUpdated {
                        thread_id: entry.thread_id.clone(),
                        config_options: entry.config_options,
                    });
                }
                if !entry.available_commands.is_empty() {
                    self.emit(TuiEngineEvent::AgentCommandsUpdated {
                        thread_id: entry.thread_id.clone(),
                        commands: entry.available_commands,
                    });
                }
                if let Some(usage) = entry.context_usage.filter(|u| u.window_tokens > 0) {
                    self.emit(TuiEngineEvent::ContextUsageUpdated {
                        thread_id: entry.thread_id.clone(),
                        usage,
                    });
                }
                if !entry.plan_entries.is_empty() {
                    self.emit(TuiEngineEvent::PlanUpdated {
                        thread_id: entry.thread_id,
                        entries: entry.plan_entries,
                    });
                }
            }
        }
        Ok(HydratedSession {
            active_thread_id,
            threads,
        })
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
        let trimmed_anchor = anchor_id.trim();
        let (source, title) = if trimmed_anchor.is_empty() {
            (Some(thread_id), None)
        } else if trimmed_anchor.len() == 36
            && trimmed_anchor
                .as_bytes()
                .iter()
                .enumerate()
                .all(|(i, b)| match i {
                    8 | 13 | 18 | 23 => *b == b'-',
                    _ => b.is_ascii_hexdigit(),
                })
        {
            (Some(trimmed_anchor), None)
        } else {
            (Some(thread_id), Some(trimmed_anchor))
        };
        let forked = self
            .client
            .fork_thread_with_title(source, title)
            .await
            .map_err(to_io)?;
        if !self.has_live_stream.load(Ordering::SeqCst) {
            let turns = self.load_hydrated_turns(&forked.thread_id).await?;
            self.emit(TuiEngineEvent::ThreadCreated {
                thread: HydratedThread {
                    id: forked.thread_id.clone(),
                    title: forked.title,
                    custom_name: forked.custom_name,
                    agent_provider: forked.agent_provider,
                    turns,
                },
            });
            let _ = self.fetch_and_emit_thread_metadata().await;
        }
        Ok(forked.thread_id)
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
        let created = self.client.create_root_thread(title).await.map_err(to_io)?;
        Ok(self.finish_created_root(created).await)
    }

    async fn create_root_in_cwd(
        &self,
        title: Option<&str>,
        cwd: Option<&str>,
    ) -> io::Result<HydratedThread> {
        let created = match self.client.create_root_thread_in_cwd(title, cwd).await {
            Ok(created) => created,
            Err(err) if is_unsupported_engine_error(&err) => {
                self.client.create_root_thread(title).await.map_err(to_io)?
            }
            Err(err) => return Err(to_io(err)),
        };
        Ok(self.finish_created_root(created).await)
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
        let target_opt = (!target_id.trim().is_empty()).then_some(target_id.trim());
        let merged = self
            .client
            .merge_thread_with_summary(source_id, target_opt, summary)
            .await
            .map_err(to_io)?;
        if !self.has_live_stream.load(Ordering::SeqCst) {
            let resolved_summary = summary
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|explicit| truncate_chars_with_ellipsis(explicit, 400))
                .unwrap_or_default();
            let meta_opt = self.fetch_and_emit_thread_metadata().await;
            let resolved_target = target_opt
                .filter(|t| *t != merged.thread_id)
                .map(str::to_string)
                .or_else(|| {
                    meta_opt.and_then(|meta| {
                        meta.into_iter()
                            .find(|m| m.thread_id == merged.thread_id)
                            .and_then(|m| m.parent_thread_id)
                    })
                })
                .unwrap_or_default();
            self.emit(TuiEngineEvent::ThreadMerged {
                thread_id: merged.thread_id,
                target_thread_id: resolved_target,
                summary: resolved_summary,
            });
        }
        Ok(())
    }

    async fn resolve_permission(&self, request_id: &str, approved: bool) -> io::Result<()> {
        let payload = PermissionDecisionPayload {
            request_id: request_id.to_string(),
            allow: approved,
        };
        self.client
            .resolve_permission(payload)
            .await
            .map_err(to_io)?;
        Ok(())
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
        let created = self
            .client
            .create_terminal(parent_thread_id, title, cwd, rows, cols)
            .await
            .map_err(to_io)?;
        let hydrated = HydratedThread {
            id: created.thread_id,
            title: created.title,
            custom_name: created.custom_name,
            agent_provider: created.agent_provider,
            turns: Vec::new(),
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

    async fn prune_worktrees(&self) -> io::Result<String> {
        let summary = self.client.prune_worktrees().await.map_err(to_io)?;
        if !self.has_live_stream.load(Ordering::SeqCst) {
            let _ = self.fetch_and_emit_thread_metadata().await;
        }
        Ok(summary)
    }

    async fn load_preferences(&self) -> io::Result<UserPreferencesSnapshot> {
        Ok(UserPreferencesSnapshot {
            theme: self.prefs.theme().map_err(to_io)?,
            theme_overrides: self.prefs.theme_prefs().map_err(to_io)?,
            keybindings: self.prefs.keybindings().map_err(to_io)?,
            ui: self.prefs.ui_prefs().map_err(to_io)?,
        })
    }

    async fn save_theme_preference(&self, theme: &str) -> io::Result<()> {
        self.prefs.clear_theme_prefs().map_err(to_io)?;
        self.prefs.set_theme(theme).map_err(to_io)?;
        Ok(())
    }

    async fn save_theme_color_override(&self, token: &str, value: Option<&str>) -> io::Result<()> {
        self.prefs
            .set_theme_color_override(token, value)
            .map_err(to_io)?;
        Ok(())
    }

    async fn save_keybinding_preference(&self, action: &str, binding: &str) -> io::Result<()> {
        self.prefs.set_keybinding(action, binding).map_err(to_io)?;
        Ok(())
    }

    async fn remove_keybinding_preference(&self, action: &str) -> io::Result<()> {
        let _ = self.prefs.remove_keybinding(action).map_err(to_io)?;
        Ok(())
    }

    async fn save_ui_preference(&self, key: &str, value: &str) -> io::Result<()> {
        self.prefs.set_ui_pref(key, value).map_err(to_io)?;
        Ok(())
    }

    async fn list_recent_user_prompts(&self, limit: usize) -> io::Result<Vec<String>> {
        match self.client.list_recent_user_prompts(limit).await {
            Ok(prompts) => Ok(prompts),
            Err(err) if is_unsupported_engine_error(&err) => Ok(Vec::new()),
            Err(err) => Err(to_io(err)),
        }
    }

    async fn list_workspace_files(&self, root: Option<&str>) -> io::Result<Vec<String>> {
        match self.client.list_workspace_files(root).await {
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
        if let Some(mut engine_rx) = self.client.subscribe_events().await.map_err(to_io)? {
            self.has_live_stream.store(true, Ordering::SeqCst);
            let tx = self.events_tx.clone();
            let in_flight = Arc::clone(&self.in_flight_turns);
            let buffered = Arc::clone(&self.buffered_sync_errors);
            let suppressed = Arc::clone(&self.suppressed_sync_errors);
            tokio::spawn(async move {
                let mut saw_disconnected = false;
                let mut receiver_closed = false;
                while let Some(ev) = engine_rx.recv().await {
                    match &ev {
                        TuiEngineEvent::DaemonDisconnected { .. } => {
                            saw_disconnected = true;
                        }
                        TuiEngineEvent::DaemonReconnected => {
                            saw_disconnected = false;
                        }
                        TuiEngineEvent::Error { message } => {
                            let is_suppressed = {
                                let mut sup = suppressed.lock().unwrap_or_else(|p| p.into_inner());
                                let now = Instant::now();
                                sup.retain(|(_, ts)| now.duration_since(*ts) < Duration::from_secs(5));
                                if let Some(pos) = sup
                                    .iter()
                                    .position(|(err_msg, _)| error_matches_sync(err_msg, message))
                                {
                                    sup.remove(pos);
                                    true
                                } else {
                                    false
                                }
                            };
                            if is_suppressed {
                                continue;
                            }
                            if in_flight.load(Ordering::SeqCst) > 0 {
                                let mut buf = buffered.lock().unwrap_or_else(|p| p.into_inner());
                                buf.push(message.clone());
                                continue;
                            }
                        }
                        _ => {}
                    }
                    if tx.send(ev).is_err() {
                        receiver_closed = true;
                        break;
                    }
                }
                if !receiver_closed && !saw_disconnected && !tx.is_closed() {
                    let _ = tx.send(TuiEngineEvent::DaemonDisconnected {
                        reason: "event stream closed".to_string(),
                    });
                }
            });
        }
        Ok(rx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::{
        AgentTurnPort, AutocompleteContextPort, EngineError, EngineEvent, EngineEventPort,
        PermissionDecisionPayload, SessionSnapshot, ShellCommandResult, ShellUseCasePort,
        TerminalPtyUseCasePort, ThreadSummary, ThreadUseCasePort, TranscriptEntry,
        TurnDispatchResult, WorktreeUseCasePort,
    };
    use grein_core::port::dto::EngineStreamEvent;

    struct StreamOnlyEngine(Mutex<Option<mpsc::UnboundedReceiver<EngineStreamEvent>>>);
    #[async_trait::async_trait]
    impl ThreadUseCasePort for StreamOnlyEngine {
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
    impl AgentTurnPort for StreamOnlyEngine {
        async fn send_turn(&self, _: &str) -> Result<TurnDispatchResult, EngineError> { unreachable!() }
        async fn send_turn_for_thread(&self, _: &str, _: &str) -> Result<TurnDispatchResult, EngineError> { unreachable!() }
        async fn resolve_permission(&self, _: PermissionDecisionPayload) -> Result<EngineEvent, EngineError> { unreachable!() }
        async fn cancel_turn(&self, _: &str) -> Result<(), EngineError> { Ok(()) }
    }
    #[async_trait::async_trait]
    impl ShellUseCasePort for StreamOnlyEngine {
        async fn run_shell_command(&self, _: &str, _: &str) -> Result<ShellCommandResult, EngineError> { unreachable!() }
    }
    impl TerminalPtyUseCasePort for StreamOnlyEngine {}
    impl WorktreeUseCasePort for StreamOnlyEngine {}
    impl AutocompleteContextPort for StreamOnlyEngine {}
    #[async_trait::async_trait]
    impl EngineEventPort for StreamOnlyEngine {
        async fn ping(&self) -> Result<(), EngineError> { Ok(()) }
        async fn subscribe_events(&self) -> Result<Option<mpsc::UnboundedReceiver<EngineStreamEvent>>, EngineError> {
            Ok(self.0.lock().await.take())
        }
    }

    #[tokio::test]
    async fn subscribe_events_forwards_reconnect_and_emits_disconnect_on_unexpected_close() {
        let (tx, rx) = mpsc::unbounded_channel();
        let port = EngineClientPort::new(StreamOnlyEngine(Mutex::new(Some(rx))));
        let mut sub_rx = port.subscribe_events().await.expect("subscribe");
        tx.send(EngineStreamEvent::DaemonDisconnected { reason: "restarting".into() }).unwrap();
        tx.send(EngineStreamEvent::DaemonReconnected).unwrap();
        assert!(matches!(tokio::time::timeout(Duration::from_millis(150), sub_rx.recv()).await.unwrap().unwrap(), TuiEngineEvent::DaemonDisconnected { reason } if reason == "restarting"));
        assert!(matches!(tokio::time::timeout(Duration::from_millis(150), sub_rx.recv()).await.unwrap().unwrap(), TuiEngineEvent::DaemonReconnected));
        drop(tx);
        let ev3 = tokio::time::timeout(Duration::from_millis(150), sub_rx.recv()).await.expect("timeout").expect("disconnect");
        assert!(matches!(ev3, TuiEngineEvent::DaemonDisconnected { reason } if reason == "event stream closed"));
    }
}
