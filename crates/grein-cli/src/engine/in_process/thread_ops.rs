use std::path::PathBuf;
use std::sync::Arc;

use grein_core::blackboard::DecisionLandmark;
use grein_core::model::{AuthorRole, ConversationNode, NodeId, ThreadId, ThreadKind, ThreadStatus};
use grein_core::port::dto::{ContextUsage, EngineStreamEvent};
use tokio::sync::oneshot;

use super::super::types::{
    is_internal_root_node, parse_typed_id, storage_err, thread_to_summary,
    truncate_chars_with_ellipsis, EngineError, ThreadSummary, INTERNAL_ROOT_CONTENT,
};
use super::thread_service::ThreadService;
use super::{EngineRuntime, SessionListenerCmd};

impl EngineRuntime {
    pub(super) async fn prepare_solicited_with_timeout(&self, thread_id: &str) {
        let target_cmd_tx = self.lock().ok().and_then(|state| {
            state
                .active_acp_sessions
                .get(thread_id)
                .map(|s| s.cmd_tx.clone())
        });
        let Some(cmd_tx) = target_cmd_tx else {
            return;
        };
        let (reply_tx, reply_rx) = oneshot::channel();
        if cmd_tx
            .send(SessionListenerCmd::PrepareSolicited { reply_tx })
            .is_err()
        {
            return;
        }
        if tokio::time::timeout(super::listener_meta::LISTENER_CANCEL_ACK_TIMEOUT, reply_rx)
            .await
            .is_err()
        {
            if let Some((sid, dgen)) = self.lock().ok().and_then(|state| {
                state
                    .active_acp_sessions
                    .get(thread_id)
                    .map(|s| (s.session_id.clone(), s.driver_gen))
            }) {
                tracing::warn!(
                    thread_id,
                    session_id = %sid,
                    timeout_ms = super::listener_meta::LISTENER_CANCEL_ACK_TIMEOUT.as_millis() as u64,
                    "PrepareSolicited reply timed out; invalidating wedged session"
                );
                self.invalidate_wedged_session(thread_id, &sid, dgen).await;
            }
        }
    }
}

fn expand_tilde_against_home(raw: &str) -> Result<PathBuf, EngineError> {
    if raw == "~" {
        let home = std::env::var_os("HOME")
            .filter(|h| !h.is_empty())
            .map(PathBuf::from)
            .ok_or_else(|| EngineError::InvalidParams("HOME is not set".to_string()))?;
        Ok(home)
    } else if let Some(rest) = raw.strip_prefix("~/") {
        let home = std::env::var_os("HOME")
            .filter(|h| !h.is_empty())
            .map(PathBuf::from)
            .ok_or_else(|| EngineError::InvalidParams("HOME is not set".to_string()))?;
        Ok(home.join(rest))
    } else {
        Ok(PathBuf::from(raw))
    }
}

impl ThreadService {
    pub(super) async fn reset_thread_session(&self, thread_id: &str) -> Result<(), EngineError> {
        let tid: ThreadId = parse_typed_id(thread_id)
            .ok_or_else(|| EngineError::NotFound(format!("thread {thread_id}")))?;
        let canonical_id = tid.0.to_string();
        let thread_id = canonical_id.as_str();
        let initial = self
            .runtime
            .storage
            .get_thread(&tid)
            .map_err(storage_err)?
            .ok_or_else(|| EngineError::NotFound(format!("thread {thread_id}")))?;
        if initial.kind != ThreadKind::Agent {
            return Err(EngineError::InvalidParams(format!(
                "cannot reset session on a {} thread",
                initial.kind
            )));
        }

        let _turn_guard = self.runtime.acquire_thread_turn_lock(thread_id).await?;
        let thread = self
            .runtime
            .storage
            .get_thread(&tid)
            .map_err(storage_err)?
            .ok_or_else(|| EngineError::NotFound(format!("thread {thread_id}")))?;
        if thread.kind != ThreadKind::Agent {
            return Err(EngineError::InvalidParams(format!(
                "cannot reset session on a {} thread",
                thread.kind
            )));
        }

        self.runtime
            .reset_thread_acp_session(tid, &canonical_id)
            .await?;
        self.runtime.turn_queues.clear_for_thread(&canonical_id);
        self.runtime.clear_thread_from_all_observers(&canonical_id);
        self.runtime.span_collector.clear_thread(&canonical_id);
        if let Err(err) = self
            .runtime
            .storage
            .prune_execution_spans(&canonical_id, 0, 0)
        {
            tracing::debug!(
                error = %err,
                thread_id = %canonical_id,
                "failed to clear execution spans on session reset"
            );
        }

        let all_threads = self.runtime.storage.list_threads().map_err(storage_err)?;
        let is_first_agent = all_threads
            .iter()
            .find(|t| t.kind == ThreadKind::Agent)
            .is_some_and(|first| first.id == tid);
        let parent_node = self
            .runtime
            .storage
            .get_node(&thread.parent_node_id)
            .map_err(storage_err)?;
        let parent_is_internal = parent_node.as_ref().is_some_and(is_internal_root_node);
        let parent_is_root_or_group = self
            .runtime
            .is_root_or_group_parent(thread.parent_thread_id)?;
        let should_replace_root = !parent_is_internal
            && parent_is_root_or_group
            && (is_first_agent || parent_node.as_ref().is_some_and(|n| n.parent_id.is_none()));

        let reset_leaf_id = if should_replace_root {
            let root_node = ConversationNode::new(
                NodeId::new(),
                None::<NodeId>,
                AuthorRole::System,
                INTERNAL_ROOT_CONTENT.to_string(),
            );
            let mut replacement = thread.clone();
            replacement.set_root_node(root_node.id);
            replacement.set_active_leaf(root_node.id);
            replacement.acp_session_id = None;
            replacement.set_status(ThreadStatus::Idle);
            self.runtime
                .storage
                .replace_thread_root(&tid, &root_node, &replacement)
                .map_err(storage_err)?;
            root_node.id
        } else {
            self.runtime
                .storage
                .update_thread_leaf(&tid, &thread.parent_node_id)
                .map_err(storage_err)?;
            self.runtime
                .storage
                .update_thread_status(&tid, ThreadStatus::Idle)
                .map_err(storage_err)?;
            thread.parent_node_id
        };

        {
            let mut state = self.runtime.lock()?;
            state.last_node = Some(reset_leaf_id);
            state.pending_thread_config.remove(&canonical_id);
        }

        self.runtime.emit_tui(EngineStreamEvent::TurnQueueUpdated {
            thread_id: canonical_id.clone(),
            queued: Vec::new(),
            paused: false,
        });
        self.runtime
            .emit_tui(EngineStreamEvent::ThreadTranscriptUpdated {
                thread_id: canonical_id.clone(),
                turns: Vec::new(),
            });
        self.runtime.emit_tui(EngineStreamEvent::PlanUpdated {
            thread_id: canonical_id.clone(),
            entries: Vec::new(),
        });
        self.runtime
            .emit_tui(EngineStreamEvent::ContextUsageUpdated {
                thread_id: canonical_id.clone(),
                usage: ContextUsage::new(0, 0),
            });
        self.runtime.emit_tui(EngineStreamEvent::AgentMetaUpdated {
            thread_id: canonical_id.clone(),
            model: None,
            mode: None,
            effort: None,
        });
        self.runtime
            .emit_tui(EngineStreamEvent::AgentConfigUpdated {
                thread_id: canonical_id.clone(),
                config_options: Vec::new(),
            });
        self.runtime
            .emit_tui(EngineStreamEvent::AgentCommandsUpdated {
                thread_id: canonical_id.clone(),
                commands: Vec::new(),
            });
        self.runtime
            .emit_tui(EngineStreamEvent::ThreadStatusChanged {
                thread_id: canonical_id,
                status: "idle".to_string(),
            });
        let meta = self.runtime.compute_thread_metadata_async().await?;
        self.runtime
            .emit_tui(EngineStreamEvent::ThreadMetadataUpdated { meta });

        Ok(())
    }

    pub(super) async fn set_thread_cwd(
        &self,
        thread_id: &str,
        cwd: &str,
    ) -> Result<String, EngineError> {
        let trimmed = cwd.trim();
        if trimmed.is_empty() {
            return Err(EngineError::InvalidParams(
                "cwd must not be empty".to_string(),
            ));
        }

        let tid: ThreadId = parse_typed_id(thread_id)
            .ok_or_else(|| EngineError::NotFound(format!("thread {thread_id}")))?;
        let canonical_id = tid.0.to_string();
        let thread_id = canonical_id.as_str();
        let initial = self
            .runtime
            .storage
            .get_thread(&tid)
            .map_err(storage_err)?
            .ok_or_else(|| EngineError::NotFound(format!("thread {thread_id}")))?;
        if initial.kind == ThreadKind::Group {
            return Err(EngineError::InvalidParams(
                "cannot set cwd on a group thread".to_string(),
            ));
        }

        let _turn_guard = self.runtime.acquire_thread_turn_lock(thread_id).await?;
        let thread = self
            .runtime
            .storage
            .get_thread(&tid)
            .map_err(storage_err)?
            .ok_or_else(|| EngineError::NotFound(format!("thread {thread_id}")))?;
        if thread.kind == ThreadKind::Group {
            return Err(EngineError::InvalidParams(
                "cannot set cwd on a group thread".to_string(),
            ));
        }

        let base_dir = self.runtime.resolve_thread_cwd(&thread);

        let expanded = expand_tilde_against_home(trimmed)?;
        let candidate = if expanded.is_relative() {
            base_dir.join(expanded)
        } else {
            expanded
        };

        if !candidate.is_dir() {
            return Err(EngineError::InvalidParams(format!(
                "directory does not exist: {}",
                candidate.display()
            )));
        }

        let canonical = tokio::fs::canonicalize(&candidate).await.map_err(|e| {
            EngineError::InvalidParams(format!(
                "failed to resolve cwd {}: {e}",
                candidate.display()
            ))
        })?;
        let resolved_str = canonical
            .to_str()
            .map(ToOwned::to_owned)
            .ok_or_else(|| EngineError::InvalidParams("cwd is not valid UTF-8".to_string()))?;

        let prev_canonical = match thread
            .cwd
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(s) => tokio::fs::canonicalize(s).await.ok(),
            None => None,
        };
        let cwd_changed = prev_canonical.as_ref() != Some(&canonical);

        if thread.kind == ThreadKind::Terminal && cwd_changed {
            let old_dims = self.runtime.teardown_active_pty(thread_id, false).await?;
            self.runtime
                .storage
                .update_thread_cwd(&tid, Some(&resolved_str))
                .map_err(storage_err)?;
            if let Some((rows, cols)) = old_dims {
                let _ = self
                    .runtime
                    .respawn_terminal_pty(tid, thread_id, PathBuf::from(&resolved_str), rows, cols)
                    .await?;
            }
        } else {
            self.runtime
                .storage
                .update_thread_cwd(&tid, Some(&resolved_str))
                .map_err(storage_err)?;
            if cwd_changed {
                let had_active = self
                    .runtime
                    .lock()?
                    .active_acp_sessions
                    .contains_key(thread_id);
                self.runtime
                    .reset_thread_acp_session(tid, thread_id)
                    .await?;
                if had_active {
                    self.runtime.emit_tui(EngineStreamEvent::AgentMetaUpdated {
                        thread_id: thread_id.to_string(),
                        model: None,
                        mode: None,
                        effort: None,
                    });
                    self.runtime
                        .emit_tui(EngineStreamEvent::AgentConfigUpdated {
                            thread_id: thread_id.to_string(),
                            config_options: Vec::new(),
                        });
                }
            }
        }

        let meta = self.runtime.compute_thread_metadata_async().await?;
        self.runtime
            .emit_tui(EngineStreamEvent::ThreadMetadataUpdated { meta });
        Ok(resolved_str)
    }

    pub(super) async fn merge_thread_with_summary(
        &self,
        source_id: &str,
        target_id: Option<&str>,
        summary: Option<&str>,
    ) -> Result<ThreadSummary, EngineError> {
        let source_tid: ThreadId = parse_typed_id(source_id)
            .ok_or_else(|| EngineError::NotFound(format!("thread {source_id}")))?;
        let source = self
            .runtime
            .storage
            .get_thread(&source_tid)
            .map_err(storage_err)?
            .ok_or_else(|| EngineError::NotFound(format!("thread {source_id}")))?;
        if source.kind != ThreadKind::Agent {
            return Err(EngineError::InvalidParams(format!(
                "cannot merge a {} thread into an agent context",
                source.kind
            )));
        }

        let explicit_target = match target_id.map(str::trim).filter(|s| !s.is_empty()) {
            Some(raw) => match parse_typed_id::<ThreadId>(raw) {
                Some(tid) if tid != source_tid => {
                    self.runtime.storage.get_thread(&tid).map_err(storage_err)?
                }
                _ => None,
            },
            None => None,
        };

        let target_thread = match explicit_target {
            Some(t) => Some(t),
            None => {
                let meta = self.runtime.compute_thread_metadata_async().await?;
                let parent_tid = meta
                    .into_iter()
                    .find(|m| m.thread_id == source.id.0.to_string())
                    .and_then(|m| m.parent_thread_id)
                    .and_then(|pid| parse_typed_id::<ThreadId>(&pid))
                    .filter(|tid| *tid != source_tid);
                match parent_tid {
                    Some(pid) => self.runtime.storage.get_thread(&pid).map_err(storage_err)?,
                    None => None,
                }
            }
        };

        let Some(target) = target_thread.filter(|t| t.id != source_tid) else {
            return Err(EngineError::InvalidParams(
                "cannot join a root context without a parent branch".to_string(),
            ));
        };
        if target.kind != ThreadKind::Agent {
            return Err(EngineError::InvalidParams(format!(
                "cannot merge into a {} thread",
                target.kind
            )));
        }

        let source_threads = self.runtime.storage.list_threads().map_err(storage_err)?;
        let source_is_first = source_threads.first().is_some_and(|t| t.id == source.id);
        let source_summary = thread_to_summary(&source, source_is_first);
        let source_title = source_summary
            .custom_name
            .clone()
            .unwrap_or_else(|| source_summary.title.clone());
        let resolved_summary = match summary.map(str::trim).filter(|s| !s.is_empty()) {
            Some(explicit) => truncate_chars_with_ellipsis(explicit, 400),
            None => {
                let turns = self.runtime.load_thread_turns(&source)?;
                let raw_digest = turns
                    .iter()
                    .rev()
                    .find(|t| t.role == "assistant" && !t.content.trim().is_empty())
                    .or_else(|| {
                        turns
                            .iter()
                            .rev()
                            .find(|t| t.role == "user" && !t.content.trim().is_empty())
                    })
                    .or_else(|| turns.iter().rev().find(|t| !t.content.trim().is_empty()))
                    .map(|t| t.content.as_str())
                    .unwrap_or(source_title.as_str());
                let normalized = raw_digest.split_whitespace().collect::<Vec<_>>().join(" ");
                truncate_chars_with_ellipsis(&normalized, 400)
            }
        };

        let target_id_str = target.id.0.to_string();
        let _target_turn_guard = self
            .runtime
            .acquire_thread_turn_lock(&target_id_str)
            .await?;
        self.runtime
            .prepare_solicited_with_timeout(&target_id_str)
            .await;
        let source_path = source
            .cwd
            .as_deref()
            .map(str::trim)
            .filter(|c| !c.is_empty())
            .or_else(|| {
                source
                    .workspace_root
                    .as_deref()
                    .map(str::trim)
                    .filter(|c| !c.is_empty())
            })
            .map(PathBuf::from)
            .unwrap_or_else(|| self.runtime.cwd.clone());
        let git_inspector = Arc::clone(&self.runtime.git_inspector);
        let source_git_status =
            tokio::task::spawn_blocking(move || git_inspector.inspect_git_status(&source_path))
                .await
                .ok()
                .flatten();
        let git_branch = source_git_status.as_ref().and_then(|s| s.branch.clone());
        let diff_stats = source_git_status
            .as_ref()
            .filter(|s| s.dirty_count > 0 && (s.added_lines > 0 || s.deleted_lines > 0))
            .map(|s| (s.added_lines, s.deleted_lines));

        let fresh_target = self
            .runtime
            .storage
            .get_thread(&target.id)
            .map_err(storage_err)?
            .ok_or_else(|| EngineError::NotFound(format!("thread {target_id_str}")))?;
        let landmark = DecisionLandmark::new(source_tid, &source_title, &resolved_summary);
        let landmark_node = landmark
            .to_conversation_node_with_diff_stats(Some(fresh_target.active_leaf_id), diff_stats);
        self.runtime
            .storage
            .insert_node(&landmark_node)
            .map_err(storage_err)?;
        self.runtime
            .storage
            .update_thread_leaf(&fresh_target.id, &landmark_node.id)
            .map_err(storage_err)?;
        let active_cmd_tx = {
            let mut state = self.runtime.lock()?;
            state.last_node = Some(landmark_node.id);
            state
                .active_acp_sessions
                .get_mut(&target_id_str)
                .map(|entry| {
                    entry.pending_landmarks.push(landmark_node.content.clone());
                    entry.cmd_tx.clone()
                })
        };
        if let Some(cmd_tx) = active_cmd_tx {
            let _ = cmd_tx.send(SessionListenerCmd::SyncLeaf(landmark_node.id));
        }

        self.runtime
            .storage
            .mark_thread_merged(&source_tid, true)
            .map_err(storage_err)?;
        let updated = self
            .runtime
            .storage
            .get_thread(&source_tid)
            .map_err(storage_err)?
            .ok_or_else(|| EngineError::NotFound(format!("thread {source_id}")))?;

        self.runtime.emit_tui(EngineStreamEvent::ThreadMerged {
            thread_id: updated.id.0.to_string(),
            target_thread_id: target_id_str,
            summary: resolved_summary,
            source_title: Some(source_title),
            git_branch,
            diff_stats,
        });
        let meta = self.runtime.compute_thread_metadata_async().await?;
        self.runtime
            .emit_tui(EngineStreamEvent::ThreadMetadataUpdated { meta });

        Ok(thread_to_summary(&updated, source_is_first))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expand_tilde_against_home_only_strips_single_leading_prefix() {
        let home = std::env::var_os("HOME").filter(|h| !h.is_empty());
        if let Some(home) = home {
            let expected = PathBuf::from(home).join("~/sub");
            assert_eq!(
                expand_tilde_against_home("~/~/sub").expect("expand"),
                expected
            );
        }
    }

    #[tokio::test]
    async fn reset_thread_session_clears_pending_thread_config() {
        use crate::engine::{InProcessEngine, ThreadUseCasePort};

        let engine = InProcessEngine::in_memory().expect("in_memory");
        let main = engine.ensure_main_thread().await.expect("main");
        {
            let mut state = engine.runtime.lock().unwrap();
            state
                .pending_thread_config
                .entry(main.thread_id.clone())
                .or_default()
                .insert("model".to_string(), "claude-sonnet".to_string());
        }

        engine
            .reset_thread_session(&main.thread_id)
            .await
            .expect("reset_thread_session");

        let state = engine.runtime.lock().unwrap();
        assert!(
            !state.pending_thread_config.contains_key(&main.thread_id),
            "reset_thread_session must clear pending_thread_config"
        );
    }

    #[tokio::test]
    async fn reset_thread_session_clears_execution_spans() {
        use crate::engine::{InProcessEngine, ThreadUseCasePort};
        use grein_core::port::dto::EngineStreamEvent;

        let engine = InProcessEngine::in_memory().expect("in_memory");
        let main = engine.ensure_main_thread().await.expect("main");

        engine
            .runtime
            .span_collector
            .on_stream_event(&EngineStreamEvent::UserTurnStarted {
                thread_id: main.thread_id.clone(),
                queue_id: None,
                user_node_id: "u-reset".into(),
                content: "hello".into(),
                attachment_count: 0,
            });
        engine
            .runtime
            .span_collector
            .on_stream_event(&EngineStreamEvent::TurnCompleted {
                thread_id: main.thread_id.clone(),
                billed_tokens: None,
            });
        assert!(
            !engine
                .runtime
                .span_collector
                .list_spans(&main.thread_id)
                .expect("list_spans")
                .is_empty(),
            "expected execution spans before reset"
        );

        engine
            .reset_thread_session(&main.thread_id)
            .await
            .expect("reset_thread_session");

        assert!(
            engine
                .runtime
                .span_collector
                .list_spans(&main.thread_id)
                .expect("list_spans after reset")
                .is_empty(),
            "reset_thread_session must clear in-memory and persisted execution spans"
        );
    }

    #[tokio::test]
    async fn reset_thread_session_preserves_snapshots_and_races_on_root_replace() {
        use crate::engine::{InProcessEngine, ThreadUseCasePort};
        use grein_core::model::{AnchorId, RaceId, SnapshotId};
        use grein_core::port::dto::{
            RaceSnapshot, RaceStatus, RacerSnapshot, RacerStatus, SnapshotBackend, SnapshotTrigger,
            WorkspaceSnapshot,
        };
        use grein_core::storage::sqlite::SqliteStorage;

        let storage = SqliteStorage::in_memory().expect("in_memory sqlite");
        let old_root = ConversationNode::new_root(AuthorRole::User, "first prompt");
        storage.insert_node(&old_root).expect("insert old root");
        let anchor_id = AnchorId::new_v7();
        let parent_tid = storage
            .create_thread_with_title(old_root.id, anchor_id, "Main")
            .expect("create parent thread");
        let child_tid = storage
            .create_thread_with_parent(old_root.id, anchor_id, Some("Child"), Some(parent_tid))
            .expect("create child thread");

        let snap = WorkspaceSnapshot {
            id: SnapshotId::new_v7(),
            thread_id: parent_tid,
            node_id: Some(old_root.id),
            turn_id: Some("turn-1".to_string()),
            tool_call_id: None,
            tool_name: None,
            trigger: SnapshotTrigger::Manual,
            label: Some("checkpoint".to_string()),
            workspace_root: "/ws/clear".to_string(),
            worktree_path: "/ws/clear".to_string(),
            backend: SnapshotBackend::GitTree,
            git_ref: Some("refs/grein/snapshots/1".to_string()),
            commit_oid: None,
            tree_oid: None,
            base_head_oid: None,
            base_branch: Some("main".to_string()),
            shadow_path: None,
            files_changed: 1,
            insertions: 2,
            deletions: 0,
            pinned: true,
            created_at_ms: 1_000,
        };
        storage.insert_snapshot(&snap).expect("insert snapshot");

        let race_id = RaceId::new_v7();
        let race = RaceSnapshot {
            id: race_id,
            parent_thread_id: parent_tid,
            fork_node_id: old_root.id,
            prompt: "race prompt".to_string(),
            workspace_root: "/ws/clear".to_string(),
            base_cwd: "/ws/clear".to_string(),
            base_ref: None,
            base_branch: Some("main".to_string()),
            base_dirty: false,
            status: RaceStatus::Resolved,
            winner_thread_id: Some(child_tid),
            resolution_mode: None,
            created_at_ms: 1_000,
            resolved_at_ms: Some(2_000),
            racers: vec![RacerSnapshot {
                slot: 0,
                thread_id: child_tid,
                provider_id: Some("claude".to_string()),
                model_override: None,
                effort_override: None,
                label: Some("R0".to_string()),
                worktree_path: None,
                branch_name: None,
                status: RacerStatus::Applied,
                live_phase: None,
                started_at_ms: Some(1_000),
                ended_at_ms: Some(1_500),
                elapsed_ms: Some(500),
                files_changed: 0,
                insertions: 0,
                deletions: 0,
                input_tokens: 0,
                output_tokens: 0,
                preflight: None,
                error: None,
            }],
        };
        storage.upsert_race(&race).expect("upsert race");

        let engine = InProcessEngine::from_storage(storage).expect("engine from storage");
        engine
            .reset_thread_session(&parent_tid.0.to_string())
            .await
            .expect("reset_thread_session");

        let updated = engine
            .runtime
            .storage
            .get_thread(&parent_tid)
            .expect("get thread")
            .expect("thread exists");
        assert_ne!(
            updated.parent_node_id, old_root.id,
            "expected reset_thread_session to replace the non-internal root"
        );
        assert_eq!(updated.active_leaf_id, updated.parent_node_id);

        let snapshots = engine
            .runtime
            .storage
            .list_snapshots_for_thread(&parent_tid)
            .expect("list snapshots");
        assert_eq!(snapshots.len(), 1);
        assert_eq!(snapshots[0].id, snap.id);
        assert!(snapshots[0].pinned);

        let persisted_race = engine
            .runtime
            .storage
            .get_race(&race_id)
            .expect("get race")
            .expect("race survives root replace");
        assert_eq!(persisted_race.parent_thread_id, parent_tid);
        assert_eq!(persisted_race.winner_thread_id, Some(child_tid));
        assert_eq!(persisted_race.racers.len(), 1);
        assert_eq!(persisted_race.racers[0].thread_id, child_tid);
    }
}
