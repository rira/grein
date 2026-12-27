use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use grein_tui::engine_port::{
    HydratedSession, HydratedThread, HydratedTurn, ThreadMeta, TuiEngineEvent,
};
use tokio::sync::mpsc;

use super::tui_to_engine::{
    is_unsupported_engine_error, to_io, EngineClientPort, InitialSessionMode,
};
use super::turn_error_dedup::TurnErrorDedup;
use crate::engine::{truncate_chars_with_ellipsis, GreinEngine, ThreadSummary};

pub(super) fn spawn_event_bridge(
    mut engine_rx: mpsc::Receiver<TuiEngineEvent>,
    tx: mpsc::UnboundedSender<TuiEngineEvent>,
    turn_dedup: Arc<TurnErrorDedup>,
    has_live_stream: Arc<AtomicBool>,
) {
    tokio::spawn(async move {
        let mut saw_disconnected = false;
        let mut receiver_closed = false;
        loop {
            let ev_opt = tokio::select! {
                _ = tx.closed() => {
                    receiver_closed = true;
                    break;
                }
                ev_opt = engine_rx.recv() => ev_opt,
            };
            let Some(ev) = ev_opt else {
                break;
            };
            match &ev {
                TuiEngineEvent::DaemonDisconnected { .. } => {
                    saw_disconnected = true;
                }
                TuiEngineEvent::DaemonReconnected => {
                    saw_disconnected = false;
                }
                TuiEngineEvent::Error { message } if turn_dedup.intercept_stream_error(message) => {
                    continue;
                }
                _ => {}
            }
            if tx.send(ev).is_err() {
                receiver_closed = true;
                break;
            }
        }
        has_live_stream.store(false, Ordering::SeqCst);
        if !receiver_closed && !saw_disconnected && !tx.is_closed() {
            let _ = tx.send(TuiEngineEvent::DaemonDisconnected {
                reason: "event stream closed".to_string(),
            });
        }
    });
}

impl<E: GreinEngine> EngineClientPort<E> {
    pub(super) async fn load_hydrated_turns(
        &self,
        thread_id: &str,
    ) -> io::Result<Vec<HydratedTurn>> {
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

    pub(super) async fn fetch_turn_queue_map(
        &self,
    ) -> io::Result<std::collections::HashMap<String, grein_core::port::dto::ThreadQueueSnapshot>>
    {
        match self.client.list_turn_queues().await {
            Ok(list) => Ok(list.into_iter().map(|q| (q.thread_id.clone(), q)).collect()),
            Err(err) if is_unsupported_engine_error(&err) => Ok(std::collections::HashMap::new()),
            Err(err) => Err(to_io(err)),
        }
    }

    pub(super) async fn hydrate_summaries(
        &self,
        summaries: Vec<ThreadSummary>,
    ) -> io::Result<Vec<HydratedThread>> {
        let queue_map = self.fetch_turn_queue_map().await?;
        let thread_ids: Vec<String> = summaries.iter().map(|s| s.thread_id.clone()).collect();
        let mut transcripts = self
            .client
            .get_thread_transcripts(&thread_ids)
            .await
            .map_err(to_io)?;
        let mut threads = Vec::with_capacity(summaries.len());
        for summary in summaries {
            let turns = transcripts
                .remove(&summary.thread_id)
                .unwrap_or_default()
                .into_iter()
                .map(|entry| HydratedTurn {
                    id: entry.node_id,
                    role: entry.role,
                    content: entry.content,
                })
                .collect();
            let queue = queue_map.get(&summary.thread_id);
            threads.push(HydratedThread {
                id: summary.thread_id,
                title: summary.title,
                custom_name: summary.custom_name,
                agent_provider: summary.agent_provider,
                status: summary.status,
                turns,
                queued_turns: queue.map(|q| q.queued_turns.clone()).unwrap_or_default(),
                queue_paused: queue.is_some_and(|q| q.paused),
                active_user_node_id: queue.and_then(|q| q.active_user_node_id.clone()),
                turn_started_at_ms: queue.and_then(|q| q.turn_started_at_ms),
                last_activity_at_ms: queue.and_then(|q| q.last_activity_at_ms),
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

    pub(super) async fn finish_created_root(&self, created: ThreadSummary) -> HydratedThread {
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
            self.emit(TuiEngineEvent::ThreadCreated {
                thread: hydrated.clone(),
            });
            let _ = self.fetch_and_emit_thread_metadata().await;
        }
        hydrated
    }

    pub(super) async fn hydrate_session_impl(&self) -> io::Result<HydratedSession> {
        let preferred_thread_id = self.take_initial_active_thread_id();
        let summaries = self.client.list_threads().await.map_err(to_io)?;
        let (mut active_thread_id, threads) = if !summaries.is_empty() {
            let threads = self.hydrate_summaries(summaries).await?;
            let active_thread_id = preferred_thread_id
                .filter(|id| threads.iter().any(|t| t.id == *id))
                .or_else(|| threads.first().map(|t| t.id.clone()))
                .unwrap_or_default();
            (active_thread_id, threads)
        } else {
            match self.initial_mode {
                InitialSessionMode::Terminal => {
                    let initial_cwd = self.get_initial_cwd();
                    let term = self
                        .client
                        .create_terminal(None, None, initial_cwd.as_deref(), 24, 80)
                        .await
                        .map_err(to_io)?;
                    let updated = self.client.list_threads().await.map_err(to_io)?;
                    let threads = if updated.is_empty() {
                        vec![HydratedThread {
                            id: term.thread_id.clone(),
                            title: term.title,
                            custom_name: term.custom_name,
                            agent_provider: term.agent_provider,
                            status: term.status,
                            turns: Vec::new(),
                            ..HydratedThread::default()
                        }]
                    } else {
                        self.hydrate_summaries(updated).await?
                    };
                    (term.thread_id, threads)
                }
                InitialSessionMode::Agent => self.hydrate_empty_agent_mode().await?,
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

    pub(super) async fn fork_thread_impl(
        &self,
        thread_id: &str,
        anchor_id: &str,
    ) -> io::Result<String> {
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
                    status: forked.status,
                    turns,
                    ..HydratedThread::default()
                },
            });
            let _ = self.fetch_and_emit_thread_metadata().await;
        }
        Ok(forked.thread_id)
    }

    pub(super) async fn merge_thread_with_summary_impl(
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
            let source_meta = meta_opt
                .as_ref()
                .and_then(|meta| meta.iter().find(|m| m.thread_id == merged.thread_id));
            let resolved_target = target_opt
                .filter(|t| *t != merged.thread_id)
                .map(str::to_string)
                .or_else(|| source_meta.and_then(|m| m.parent_thread_id.clone()))
                .unwrap_or_default();
            let source_title = merged
                .custom_name
                .clone()
                .or_else(|| (!merged.title.trim().is_empty()).then_some(merged.title.clone()));
            let git_branch = source_meta.and_then(|m| m.git_branch.clone());
            let diff_stats = source_meta
                .filter(|m| m.git_dirty > 0 && (m.git_added > 0 || m.git_deleted > 0))
                .map(|m| (m.git_added, m.git_deleted));
            self.emit(TuiEngineEvent::ThreadMerged {
                thread_id: merged.thread_id,
                target_thread_id: resolved_target,
                summary: resolved_summary,
                source_title,
                git_branch,
                diff_stats,
            });
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[tokio::test]
    async fn stream_bridge_exits_promptly_when_receiver_drops() {
        let (engine_tx, engine_rx) = mpsc::channel(16);
        let (tx, rx) = mpsc::unbounded_channel();
        let dedup = Arc::new(TurnErrorDedup::default());
        let live = Arc::new(AtomicBool::new(true));

        spawn_event_bridge(engine_rx, tx, dedup, Arc::clone(&live));
        tokio::time::sleep(Duration::from_millis(20)).await;
        drop(rx);

        tokio::time::timeout(Duration::from_millis(200), engine_tx.closed())
            .await
            .expect("stream_bridge must close engine_rx promptly when TUI rx drops");
    }
}
