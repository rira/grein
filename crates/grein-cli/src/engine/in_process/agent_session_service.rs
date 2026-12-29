use std::path::PathBuf;
use std::sync::Arc;

use grein_acp::{filter_supported_mcp_servers, AgentDriverError, DriverEvent};
use grein_core::model::{AuthorRole, ConversationNode, Thread, ThreadId, ThreadKind};
use grein_core::port::dto::{
    AgentSessionListResult, AgentSessionSummary, EngineStreamEvent, HydratedTurn,
};
use tokio::sync::mpsc;

use super::super::types::{
    format_driver_failure, is_unsupported_method_error, parse_typed_id, storage_err,
    thread_to_summary, EngineError, ThreadSummary,
};
use super::providers::AcpProviderRuntime;
use super::session_replay::{drain_load_replay_events, thread_has_non_system_turns};
use super::EngineRuntime;

fn is_generic_thread_title(title: &str) -> bool {
    let trimmed = title.trim();
    if trimmed.is_empty() {
        return true;
    }
    let lower = trimmed.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "agent" | "assistant" | "thread" | "new thread"
    ) {
        return true;
    }
    if let Some(rest) = lower
        .strip_prefix("agent ")
        .or_else(|| lower.strip_prefix("root "))
    {
        return !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit());
    }
    false
}

fn canonicalize_dir_arg(cwd: Option<&str>) -> Result<Option<String>, EngineError> {
    let Some(raw) = cwd.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    let path = PathBuf::from(raw);
    if !path.is_dir() {
        return Err(EngineError::InvalidParams(format!(
            "cwd does not exist or is not a directory: {}",
            path.display()
        )));
    }
    let canonical = std::fs::canonicalize(&path).map_err(|e| {
        EngineError::InvalidParams(format!("failed to resolve cwd {}: {e}", path.display()))
    })?;
    let s = canonical
        .to_str()
        .map(ToOwned::to_owned)
        .ok_or_else(|| EngineError::InvalidParams("cwd is not valid UTF-8".to_string()))?;
    Ok(Some(s))
}

impl EngineRuntime {
    fn resolve_session_provider(
        &self,
        thread: &Thread,
    ) -> Result<Option<Arc<AcpProviderRuntime>>, EngineError> {
        let provider = if thread.kind == ThreadKind::Agent {
            self.driver_registry
                .resolve_runtime_for_thread(thread, self.prefs.as_ref())?
        } else {
            self.driver_registry
                .effective_available_default_provider(self.prefs.as_ref())
        };
        Ok(provider.filter(|p| p.acp_config(&self.cwd).is_some()))
    }
}

pub(super) struct AgentSessionService {
    runtime: Arc<EngineRuntime>,
}

impl AgentSessionService {
    pub(super) fn new(runtime: Arc<EngineRuntime>) -> Self {
        Self { runtime }
    }

    pub(super) async fn list_agent_sessions(
        &self,
        thread_id: &str,
        cwd: Option<&str>,
    ) -> Result<AgentSessionListResult, EngineError> {
        let tid: ThreadId = parse_typed_id(thread_id)
            .ok_or_else(|| EngineError::NotFound(format!("thread {thread_id}")))?;
        let thread = self
            .runtime
            .storage
            .get_thread(&tid)
            .map_err(storage_err)?
            .ok_or_else(|| EngineError::NotFound(format!("thread {thread_id}")))?;

        let Some(provider) = self.runtime.resolve_session_provider(&thread)? else {
            return Ok(AgentSessionListResult {
                supported: false,
                provider_id: None,
                sessions: Vec::new(),
            });
        };
        let cfg = provider
            .acp_config(&self.runtime.cwd)
            .ok_or_else(|| EngineError::Transport("no ACP agent configured".to_string()))?;

        let (driver_scope_key, prepared) = self
            .runtime
            .prepare_profile_spawn_for_thread(&thread, &cfg)
            .await?;
        let (driver, driver_gen, caps) = provider
            .ensure_driver_with_caps(
                &driver_scope_key,
                &prepared.spawn_config,
                self.runtime.driver_registry.next_generation_seq(),
            )
            .await?;

        if !caps.session_capabilities.list {
            return Ok(AgentSessionListResult {
                supported: false,
                provider_id: Some(provider.id.clone()),
                sessions: Vec::new(),
            });
        }

        let cwd_path = cwd
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);
        let list_res = tokio::time::timeout(
            super::providers::ACP_SESSION_RPC_TIMEOUT,
            driver.list_sessions(cwd_path.as_deref()),
        )
        .await;
        match list_res {
            Err(_elapsed) => {
                let invalidated = provider
                    .force_invalidate_driver(
                        &driver_scope_key,
                        &driver,
                        driver_gen,
                        &self.runtime.state,
                    )
                    .await;
                for tid in invalidated {
                    self.runtime.reconcile_parent_idle(&tid, true);
                }
                Err(EngineError::Transport(format!(
                    "ACP list_sessions timed out after {}ms",
                    super::providers::ACP_SESSION_RPC_TIMEOUT.as_millis()
                )))
            }
            Ok(Ok(sessions)) => Ok(AgentSessionListResult {
                supported: true,
                provider_id: Some(provider.id.clone()),
                sessions: sessions
                    .into_iter()
                    .map(|s| AgentSessionSummary {
                        session_id: s.session_id,
                        cwd: s.cwd,
                        title: s.title,
                        updated_at: s.updated_at,
                    })
                    .collect(),
            }),
            Ok(Err(err))
                if matches!(err, AgentDriverError::Unsupported(_))
                    || is_unsupported_method_error(&err) =>
            {
                Ok(AgentSessionListResult {
                    supported: false,
                    provider_id: Some(provider.id.clone()),
                    sessions: Vec::new(),
                })
            }
            Ok(Err(err)) => {
                let msg = format_driver_failure("ACP list_sessions failed", &err, driver.as_ref());
                let invalidated = provider
                    .invalidate_driver_if_dead(
                        &driver_scope_key,
                        &driver,
                        driver_gen,
                        &self.runtime.state,
                    )
                    .await;
                for tid in invalidated {
                    self.runtime.reconcile_parent_idle(&tid, true);
                }
                Err(if msg.contains("-32602") {
                    EngineError::InvalidParams(msg)
                } else {
                    EngineError::Transport(msg)
                })
            }
        }
    }

    async fn create_resume_target_thread(
        &self,
        anchor_thread: &Thread,
        resolved_cwd: Option<String>,
        explicit_title: Option<&str>,
    ) -> Result<Thread, EngineError> {
        let profile_id = self.runtime.resolve_thread_profile_id(anchor_thread);
        let profile_cfg = self.runtime.resolve_profile_config_or_default(&profile_id);
        let anchor_provider = if anchor_thread.kind == ThreadKind::Agent {
            anchor_thread.agent_provider.as_deref()
        } else {
            None
        };
        let resolved_provider = self
            .runtime
            .resolve_default_provider_for_profile(&profile_cfg, anchor_provider)?;

        let parent_group_id = if anchor_thread.kind == ThreadKind::Group {
            Some(anchor_thread.id)
        } else if let Some(pid) = anchor_thread.parent_thread_id {
            self.runtime
                .storage
                .get_thread(&pid)
                .map_err(storage_err)?
                .filter(|t| t.kind == ThreadKind::Group)
                .map(|t| t.id)
        } else {
            None
        };

        let effective_cwd = resolved_cwd.or_else(|| {
            anchor_thread
                .cwd
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .or_else(|| {
                    anchor_thread
                        .workspace_root
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                })
        });

        let (parent_tid, child_cwd, workspace_root) = if let Some(group_id) = parent_group_id {
            let parent_group = self
                .runtime
                .storage
                .get_thread(&group_id)
                .map_err(storage_err)?;
            let ws_root = self.runtime.resolve_agent_thread_workspace_root(
                effective_cwd.as_deref(),
                effective_cwd.is_some(),
                parent_group.as_ref(),
            );
            (group_id, effective_cwd, ws_root)
        } else {
            let (_, _, canonical_cwd_str, target_root_str) = self
                .runtime
                .resolve_canonical_dir_input(effective_cwd.as_deref())?;
            let (root_group, group_created) = self.runtime.ensure_profile_root_group(
                PathBuf::from(&canonical_cwd_str).as_path(),
                PathBuf::from(&target_root_str).as_path(),
                &profile_cfg.name,
            )?;
            if group_created {
                self.runtime.emit_group_created(&root_group);
            }
            (
                root_group.id,
                Some(canonical_cwd_str),
                Some(target_root_str),
            )
        };

        let existing_threads = self.runtime.storage.list_threads().map_err(storage_err)?;
        let default_title = match explicit_title.map(str::trim).filter(|s| !s.is_empty()) {
            Some(t) => t.to_string(),
            None => self
                .runtime
                .next_child_agent_title(&existing_threads, false),
        };

        let root_node = ConversationNode::new_root(AuthorRole::System, "");
        self.runtime
            .storage
            .insert_node(&root_node)
            .map_err(storage_err)?;
        let created = self.runtime.insert_new_thread_with_anchor_and_profile(
            root_node.id,
            default_title,
            None,
            Some(parent_tid),
            ThreadKind::Agent,
            child_cwd,
            resolved_provider,
            workspace_root,
            Some(profile_cfg.name),
        )?;
        if let Ok(mut state) = self.runtime.lock() {
            state.last_node = Some(root_node.id);
        }
        Ok(created)
    }

    pub(super) async fn resume_agent_session(
        &self,
        thread_id: &str,
        session_id: &str,
        cwd: Option<&str>,
        title: Option<&str>,
    ) -> Result<ThreadSummary, EngineError> {
        let trimmed_sid = session_id.trim();
        if trimmed_sid.is_empty() {
            return Err(EngineError::InvalidParams(
                "session_id must not be empty".to_string(),
            ));
        }

        let anchor_tid: ThreadId = parse_typed_id(thread_id)
            .ok_or_else(|| EngineError::NotFound(format!("thread {thread_id}")))?;
        let anchor_id_str = anchor_tid.0.to_string();
        let resolved_cwd = canonicalize_dir_arg(cwd)?;

        let anchor_guard = self
            .runtime
            .acquire_thread_turn_lock(&anchor_id_str)
            .await?;
        let anchor_thread = self
            .runtime
            .storage
            .get_thread(&anchor_tid)
            .map_err(storage_err)?
            .ok_or_else(|| EngineError::NotFound(format!("thread {thread_id}")))?;

        let existing_threads = self.runtime.storage.list_threads().map_err(storage_err)?;
        let dedup_match = existing_threads
            .iter()
            .find(|t| {
                t.kind == ThreadKind::Agent && t.acp_session_id.as_deref() == Some(trimmed_sid)
            })
            .cloned();

        let (_turn_guard, target_thread, newly_created, already_attached) =
            if let Some(existing) = dedup_match {
                let existing_id = existing.id.0.to_string();
                let guard = if existing.id == anchor_tid {
                    anchor_guard
                } else {
                    drop(anchor_guard);
                    self.runtime.acquire_thread_turn_lock(&existing_id).await?
                };
                let fresh_existing = self
                    .runtime
                    .storage
                    .get_thread(&existing.id)
                    .map_err(storage_err)?
                    .ok_or_else(|| EngineError::NotFound(format!("thread {existing_id}")))?;
                let attached = {
                    let state = self.runtime.lock()?;
                    state
                        .active_acp_sessions
                        .get(&existing_id)
                        .is_some_and(|s| s.session_id == trimmed_sid && !s.cmd_tx.is_closed())
                };
                (guard, fresh_existing, false, attached)
            } else {
                let reusable = anchor_thread.kind == ThreadKind::Agent
                    && anchor_thread.acp_session_id.is_none()
                    && !thread_has_non_system_turns(&self.runtime, &anchor_thread)?;
                if reusable {
                    if let Some(dir) = resolved_cwd.as_deref() {
                        self.runtime
                            .storage
                            .update_thread_cwd(&anchor_thread.id, Some(dir))
                            .map_err(storage_err)?;
                    }
                    let refreshed = self
                        .runtime
                        .storage
                        .get_thread(&anchor_thread.id)
                        .map_err(storage_err)?
                        .ok_or_else(|| EngineError::NotFound(format!("thread {thread_id}")))?;
                    (anchor_guard, refreshed, false, false)
                } else {
                    let created = self
                        .create_resume_target_thread(&anchor_thread, resolved_cwd, title)
                        .await?;
                    drop(anchor_guard);
                    let created_id_str = created.id.0.to_string();
                    let guard = self
                        .runtime
                        .acquire_thread_turn_lock(&created_id_str)
                        .await?;
                    (guard, created, true, false)
                }
            };

        let target_tid = target_thread.id;
        let target_id_str = target_tid.0.to_string();

        let target_thread = self
            .runtime
            .storage
            .get_thread(&target_tid)
            .map_err(storage_err)?
            .ok_or_else(|| EngineError::NotFound(format!("thread {target_id_str}")))?;

        let mut replayed_title = None;
        if !already_attached {
            self.runtime
                .clear_thread_subagents_from_all_observers(&target_id_str);
            let attach_res = self
                .attach_resumed_acp_session(&target_thread, trimmed_sid)
                .await;
            match attach_res {
                Ok((resolved_sid, title_opt)) => {
                    replayed_title = title_opt;
                    self.runtime
                        .storage
                        .update_thread_acp_session_id(&target_tid, Some(&resolved_sid))
                        .map_err(storage_err)?;
                }
                Err(err) => {
                    if newly_created {
                        let _ = self.runtime.storage.delete_thread(&target_tid);
                    }
                    return Err(err);
                }
            }
        }

        let explicit_title = title
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or(replayed_title);
        if let Some(new_title) = explicit_title {
            if target_thread.custom_name.is_none() && is_generic_thread_title(&target_thread.title)
            {
                self.runtime
                    .storage
                    .update_thread_title(&target_tid, &new_title)
                    .map_err(storage_err)?;
                if !newly_created {
                    self.runtime
                        .emit_tui(EngineStreamEvent::ThreadTitleUpdated {
                            thread_id: target_id_str.clone(),
                            title: new_title,
                        });
                }
            }
        }

        let final_thread = self
            .runtime
            .storage
            .get_thread(&target_tid)
            .map_err(storage_err)?
            .ok_or_else(|| EngineError::NotFound(format!("thread {target_id_str}")))?;
        let all_threads = self.runtime.storage.list_threads().map_err(storage_err)?;
        let is_first = all_threads.first().is_some_and(|t| t.id == target_tid);

        if newly_created {
            let turns = self
                .runtime
                .load_thread_turns(&final_thread)?
                .into_iter()
                .map(|entry| HydratedTurn {
                    id: entry.node_id,
                    role: entry.role,
                    content: entry.content,
                })
                .collect();
            return self
                .runtime
                .emit_thread_created_with_turns(&final_thread, is_first, turns)
                .await;
        }

        if !already_attached {
            let turns = self
                .runtime
                .load_thread_turns(&final_thread)?
                .into_iter()
                .map(|entry| HydratedTurn {
                    id: entry.node_id,
                    role: entry.role,
                    content: entry.content,
                })
                .collect();
            self.runtime
                .emit_tui(EngineStreamEvent::ThreadTranscriptUpdated {
                    thread_id: target_id_str.clone(),
                    turns,
                });
            let meta = self.runtime.compute_thread_metadata_async().await?;
            self.runtime
                .emit_tui(EngineStreamEvent::ThreadMetadataUpdated { meta });
        }

        Ok(thread_to_summary(&final_thread, is_first))
    }

    async fn attach_resumed_acp_session(
        &self,
        thread: &Thread,
        session_id: &str,
    ) -> Result<(String, Option<String>), EngineError> {
        let tid = thread.id;
        let thread_id = tid.0.to_string();
        let provider = self
            .runtime
            .resolve_session_provider(thread)?
            .ok_or_else(|| EngineError::Transport("no ACP agent configured".to_string()))?;
        let cfg = provider
            .acp_config(&self.runtime.cwd)
            .ok_or_else(|| EngineError::Transport("no ACP agent configured".to_string()))?;

        let (driver_scope_key, prepared) = self
            .runtime
            .prepare_profile_spawn_for_thread(thread, &cfg)
            .await?;
        let (driver, driver_gen, caps) = provider
            .ensure_driver_with_caps(
                &driver_scope_key,
                &prepared.spawn_config,
                self.runtime.driver_registry.next_generation_seq(),
            )
            .await?;

        let session_cwd = self.runtime.resolve_thread_cwd(thread);
        let session_options = self
            .runtime
            .session_options_for_thread(&provider, thread, &session_cwd)
            .await;
        let filtered_mcp =
            filter_supported_mcp_servers(&prepared.mcp_servers, caps.mcp_capabilities.as_ref());
        let persist_history = !thread_has_non_system_turns(&self.runtime, thread)?;

        if caps.load_session || caps.session_capabilities.load {
            let requested_rx = driver.subscribe_session(session_id);
            let load_res = self
                .runtime
                .run_session_rpc_timeout(
                    "load_session",
                    &provider,
                    &driver_scope_key,
                    &driver,
                    driver_gen,
                    driver.load_session_with_options(
                        session_id,
                        &session_cwd,
                        &filtered_mcp,
                        &session_options,
                    ),
                )
                .await?;
            let info = match load_res {
                Ok(info) => info,
                Err(err) => {
                    let msg =
                        format_driver_failure("ACP load_session failed", &err, driver.as_ref());
                    let invalidated = provider
                        .invalidate_driver_if_dead(
                            &driver_scope_key,
                            &driver,
                            driver_gen,
                            &self.runtime.state,
                        )
                        .await;
                    for tid in invalidated {
                        self.runtime.reconcile_parent_idle(&tid, true);
                    }
                    return Err(
                        if matches!(err, AgentDriverError::Unsupported(_))
                            || is_unsupported_method_error(&err)
                        {
                            EngineError::Protocol(msg)
                        } else {
                            EngineError::Transport(msg)
                        },
                    );
                }
            };

            let mut events_rx = if !info.session_id.is_empty() && info.session_id != session_id {
                if driver.alias_session(&info.session_id, session_id).await {
                    requested_rx
                } else {
                    let remapped_rx = driver.subscribe_session(&info.session_id);
                    merge_remapped_session_streams(requested_rx, remapped_rx)
                }
            } else {
                requested_rx
            };

            let outcome = drain_load_replay_events(
                &self.runtime,
                tid,
                thread.active_leaf_id,
                &mut events_rx,
                persist_history,
            )
            .await?;

            self.runtime
                .activate_session_for_thread(
                    &provider,
                    driver,
                    &driver_scope_key,
                    driver_gen,
                    caps.supports_image_prompts,
                    tid,
                    &thread_id,
                    outcome.leaf_id,
                    &info,
                    Some(events_rx),
                    Some(outcome.seed),
                    true,
                )
                .await?;
            return Ok((info.session_id, outcome.session_title));
        }

        let resume_res = self
            .runtime
            .run_session_rpc_timeout(
                "resume_session",
                &provider,
                &driver_scope_key,
                &driver,
                driver_gen,
                driver.resume_session_with_options(
                    session_id,
                    &session_cwd,
                    &filtered_mcp,
                    &session_options,
                ),
            )
            .await?;
        let info = match resume_res {
            Ok(info) => info,
            Err(err) => {
                let msg = format_driver_failure("ACP resume_session failed", &err, driver.as_ref());
                let invalidated = provider
                    .invalidate_driver_if_dead(
                        &driver_scope_key,
                        &driver,
                        driver_gen,
                        &self.runtime.state,
                    )
                    .await;
                for tid in invalidated {
                    self.runtime.reconcile_parent_idle(&tid, true);
                }
                return Err(
                    if matches!(err, AgentDriverError::Unsupported(_))
                        || is_unsupported_method_error(&err)
                    {
                        EngineError::Protocol(msg)
                    } else {
                        EngineError::Transport(msg)
                    },
                );
            }
        };

        let events_rx = if !info.session_id.is_empty() && info.session_id != session_id {
            let remapped_rx = driver.subscribe_session(&info.session_id);
            if driver.alias_session(session_id, &info.session_id).await {
                Some(remapped_rx)
            } else {
                let requested_rx = driver.subscribe_session(session_id);
                Some(merge_remapped_session_streams(requested_rx, remapped_rx))
            }
        } else {
            None
        };

        self.runtime
            .activate_session_for_thread(
                &provider,
                driver,
                &driver_scope_key,
                driver_gen,
                caps.supports_image_prompts,
                tid,
                &thread_id,
                thread.active_leaf_id,
                &info,
                events_rx,
                None,
                true,
            )
            .await?;
        Ok((info.session_id, None))
    }
}

fn merge_remapped_session_streams(
    mut requested_rx: mpsc::UnboundedReceiver<DriverEvent>,
    mut remapped_rx: mpsc::UnboundedReceiver<DriverEvent>,
) -> mpsc::UnboundedReceiver<DriverEvent> {
    let (merged_tx, merged_rx) = mpsc::unbounded_channel();
    while let Ok(ev) = requested_rx.try_recv() {
        let _ = merged_tx.send(ev);
    }
    while let Ok(ev) = remapped_rx.try_recv() {
        let _ = merged_tx.send(ev);
    }
    tokio::spawn(async move {
        let mut req_open = true;
        let mut remap_open = true;
        while req_open || remap_open {
            tokio::select! {
                _ = merged_tx.closed() => break,
                ev = requested_rx.recv(), if req_open => match ev {
                    Some(e) => {
                        if merged_tx.send(e).is_err() {
                            break;
                        }
                    }
                    None => req_open = false,
                },
                ev = remapped_rx.recv(), if remap_open => match ev {
                    Some(e) => {
                        if merged_tx.send(e).is_err() {
                            break;
                        }
                    }
                    None => remap_open = false,
                },
            }
        }
    });
    merged_rx
}
