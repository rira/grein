use std::path::PathBuf;

use grein_core::model::{
    AuthorRole, ConversationNode, NodeId, ThreadId, ThreadKind, ThreadStatus,
};
use grein_core::port::dto::{ContextUsage, EngineStreamEvent};

use super::super::types::{
    is_internal_root_node, parse_typed_id, storage_err, EngineError, INTERNAL_ROOT_CONTENT,
};
use super::InProcessEngine;

fn expand_tilde_against_home(raw: &str) -> Result<PathBuf, EngineError> {
    if raw == "~" || raw.starts_with("~/") {
        let home = std::env::var_os("HOME")
            .filter(|h| !h.is_empty())
            .map(PathBuf::from)
            .ok_or_else(|| EngineError::InvalidParams("HOME is not set".to_string()))?;
        if raw == "~" {
            Ok(home)
        } else {
            Ok(home.join(raw.trim_start_matches("~/")))
        }
    } else {
        Ok(PathBuf::from(raw))
    }
}

impl InProcessEngine {
    pub(super) async fn reset_thread_session_impl(
        &self,
        thread_id: &str,
    ) -> Result<(), EngineError> {
        let tid: ThreadId = parse_typed_id(thread_id)
            .ok_or_else(|| EngineError::NotFound(format!("thread {thread_id}")))?;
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

        self.runtime.reset_thread_acp_session(tid, thread_id).await?;
        self.runtime.clear_thread_from_all_observers(thread_id);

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
            && (is_first_agent
                || parent_node.as_ref().is_some_and(|n| n.parent_id.is_none()));

        let reset_leaf_id = if should_replace_root {
            let root_node = ConversationNode::new(
                NodeId::new(),
                None::<NodeId>,
                AuthorRole::System,
                INTERNAL_ROOT_CONTENT.to_string(),
            );
            let mut replacement = thread.clone();
            replacement.parent_node_id = root_node.id;
            replacement.head_node_id = root_node.id;
            replacement.active_leaf_id = root_node.id;
            replacement.leaf_node_id = root_node.id;
            replacement.acp_session_id = None;
            replacement.status = ThreadStatus::Idle;
            replacement.state = ThreadStatus::Idle;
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
        }

        self.runtime.emit_tui(EngineStreamEvent::PlanUpdated {
            thread_id: thread_id.to_string(),
            entries: Vec::new(),
        });
        self.runtime
            .emit_tui(EngineStreamEvent::ContextUsageUpdated {
                thread_id: thread_id.to_string(),
                usage: ContextUsage::new(0, 0),
            });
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
        self.runtime
            .emit_tui(EngineStreamEvent::AgentCommandsUpdated {
                thread_id: thread_id.to_string(),
                commands: Vec::new(),
            });
        self.runtime
            .emit_tui(EngineStreamEvent::ThreadStatusChanged {
                thread_id: thread_id.to_string(),
                status: "idle".to_string(),
            });
        let meta = self.runtime.compute_thread_metadata_async().await?;
        self.runtime
            .emit_tui(EngineStreamEvent::ThreadMetadataUpdated { meta });

        Ok(())
    }

    pub(super) async fn set_thread_cwd_impl(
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

        let canonical = std::fs::canonicalize(&candidate).map_err(|e| {
            EngineError::InvalidParams(format!(
                "failed to resolve cwd {}: {e}",
                candidate.display()
            ))
        })?;
        let resolved_str = canonical.to_str().map(ToOwned::to_owned).ok_or_else(|| {
            EngineError::InvalidParams("cwd is not valid UTF-8".to_string())
        })?;

        let prev_canonical = thread
            .cwd
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .and_then(|s| std::fs::canonicalize(s).ok());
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
                self.runtime.reset_thread_acp_session(tid, thread_id).await?;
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
}
