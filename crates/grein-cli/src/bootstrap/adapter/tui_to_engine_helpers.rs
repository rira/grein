use std::collections::HashMap;
use std::io;
use std::sync::atomic::Ordering;

use grein_tui::engine_port::{
    EnqueueTurnResult, HydratedThread, ProviderQuotaSnapshot, PtyScreenSnapshot, SubagentSnapshot,
    SubagentTranscriptSnapshot, TuiEngineEvent,
};

use super::tui_to_engine::{is_unsupported_engine_error, to_io, EngineClientPort};
use crate::engine::GreinEngine;

impl<E: GreinEngine> EngineClientPort<E> {
    pub(super) async fn enqueue_thread_turn_impl(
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

    pub(super) async fn provider_quota_impl(
        &self,
        thread_id: Option<&str>,
    ) -> io::Result<Option<ProviderQuotaSnapshot>> {
        match self.client.provider_quota(thread_id).await {
            Ok(quota) => Ok(quota),
            Err(err) if is_unsupported_engine_error(&err) => Ok(None),
            Err(err) => Err(to_io(err)),
        }
    }

    pub(super) async fn list_subagents_impl(
        &self,
    ) -> io::Result<HashMap<String, Vec<SubagentSnapshot>>> {
        match self.client.list_subagents().await {
            Ok(map) => Ok(map),
            Err(err) if is_unsupported_engine_error(&err) => Ok(HashMap::new()),
            Err(err) => Err(to_io(err)),
        }
    }

    pub(super) async fn subagent_transcript_impl(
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

    pub(super) async fn dismiss_subagent_impl(
        &self,
        thread_id: &str,
        subagent_id: &str,
    ) -> io::Result<bool> {
        match self.client.dismiss_subagent(thread_id, subagent_id).await {
            Ok(dismissed) => Ok(dismissed),
            Err(err) if is_unsupported_engine_error(&err) => Ok(false),
            Err(err) => Err(to_io(err)),
        }
    }

    pub(super) async fn dismiss_terminal_subagents_impl(
        &self,
        thread_id: &str,
    ) -> io::Result<usize> {
        match self.client.dismiss_terminal_subagents(thread_id).await {
            Ok(count) => Ok(count),
            Err(err) if is_unsupported_engine_error(&err) => Ok(0),
            Err(err) => Err(to_io(err)),
        }
    }

    pub(super) async fn create_terminal_impl(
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

    pub(super) async fn ensure_thread_worktree_impl(&self, thread_id: &str) -> io::Result<String> {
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

    pub(super) async fn switch_thread_worktree_impl(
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

    pub(super) async fn remove_worktree_impl(&self, path: &str, force: bool) -> io::Result<()> {
        self.client
            .remove_worktree(path, force)
            .await
            .map_err(to_io)?;
        if !self.has_live_stream.load(Ordering::SeqCst) {
            let _ = self.fetch_and_emit_thread_metadata().await;
        }
        Ok(())
    }

    pub(super) async fn prune_worktrees_impl(&self) -> io::Result<String> {
        let summary = self.client.prune_worktrees().await.map_err(to_io)?;
        if !self.has_live_stream.load(Ordering::SeqCst) {
            let _ = self.fetch_and_emit_thread_metadata().await;
        }
        Ok(summary)
    }

    pub(super) async fn pty_scroll_impl(
        &self,
        thread_id: &str,
        delta: isize,
    ) -> io::Result<PtyScreenSnapshot> {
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

    pub(super) async fn pty_restart_impl(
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
}
