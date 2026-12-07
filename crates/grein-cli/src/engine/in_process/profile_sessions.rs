use std::path::PathBuf;
use std::sync::Arc;

use grein_acp::{filter_supported_mcp_servers, AgentDriverError, DriverEvent};
use grein_core::model::{AuthorRole, ConversationNode, NodeId, Thread, ThreadId, ThreadKind};
use grein_core::port::dto::{
    AgentSessionListResult, AgentSessionSummary, AgentSlashCommand, ContextUsage,
    EngineStreamEvent, HydratedTurn, PlanEntry, PlanEntryStatus,
};
use tokio::sync::mpsc;

use super::super::types::{
    acp_config_option_to_core, extract_model_mode_effort_from_options, format_driver_failure,
    is_internal_root_node, is_mode_option, is_model_option, is_unsupported_method_error,
    merge_updated_config_options, parse_typed_id, storage_err, thread_to_summary, EngineError,
    ThreadSummary,
};
use super::acp::ReplaySessionSeed;
use super::providers::AcpProviderRuntime;
use super::{EngineRuntime, InProcessEngine};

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
    if let Some(rest) = lower.strip_prefix("agent ").or_else(|| lower.strip_prefix("root ")) {
        return !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit());
    }
    false
}

fn thread_has_non_system_turns(
    runtime: &EngineRuntime,
    thread: &Thread,
) -> Result<bool, EngineError> {
    let trunk = runtime
        .storage
        .get_trunk_path(&thread.active_leaf_id)
        .map_err(storage_err)?;
    Ok(trunk
        .iter()
        .any(|n| !is_internal_root_node(n) && n.role != AuthorRole::System))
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

struct ReplayOutcome {
    leaf_id: NodeId,
    seed: ReplaySessionSeed,
    session_title: Option<String>,
}

fn flush_replay_chunk(
    runtime: &EngineRuntime,
    tid: ThreadId,
    leaf_id: &mut NodeId,
    pending_role: &mut Option<AuthorRole>,
    pending_text: &mut String,
    persist_history: bool,
) -> Result<(), EngineError> {
    let Some(role) = pending_role.take() else {
        pending_text.clear();
        return Ok(());
    };
    let text = std::mem::take(pending_text);
    if persist_history && !text.trim().is_empty() {
        *leaf_id = runtime.persist_node_and_advance_leaf(tid, *leaf_id, role, text)?;
    }
    Ok(())
}

async fn drain_load_replay_events(
    runtime: &EngineRuntime,
    tid: ThreadId,
    initial_leaf_id: NodeId,
    events_rx: &mut mpsc::UnboundedReceiver<DriverEvent>,
    persist_history: bool,
) -> Result<ReplayOutcome, EngineError> {
    let mut leaf_id = initial_leaf_id;
    let mut seed = ReplaySessionSeed::default();
    let mut session_title = None;
    let mut pending_role: Option<AuthorRole> = None;
    let mut pending_text = String::new();

    for pass in 0..2 {
        if pass > 0 {
            tokio::task::yield_now().await;
        }
        while let Ok(ev) = events_rx.try_recv() {
            match ev {
                DriverEvent::UserMessageChunk { text, .. } => {
                    if pending_role != Some(AuthorRole::User) {
                        flush_replay_chunk(
                            runtime,
                            tid,
                            &mut leaf_id,
                            &mut pending_role,
                            &mut pending_text,
                            persist_history,
                        )?;
                        pending_role = Some(AuthorRole::User);
                    }
                    pending_text.push_str(&text);
                }
                DriverEvent::StreamChunk { text, .. } => {
                    if pending_role != Some(AuthorRole::Assistant) {
                        flush_replay_chunk(
                            runtime,
                            tid,
                            &mut leaf_id,
                            &mut pending_role,
                            &mut pending_text,
                            persist_history,
                        )?;
                        pending_role = Some(AuthorRole::Assistant);
                    }
                    pending_text.push_str(&text);
                }
                DriverEvent::AvailableCommandsUpdate { commands, .. } => {
                    seed.available_commands = commands
                        .into_iter()
                        .map(|c| AgentSlashCommand {
                            name: c.name,
                            description: c.description,
                        })
                        .collect();
                }
                DriverEvent::PlanUpdate { entries, .. } => {
                    seed.plan_entries = entries
                        .into_iter()
                        .map(|e| PlanEntry {
                            content: e.content,
                            status: PlanEntryStatus::parse_lossy(&e.status),
                            priority: e.priority,
                        })
                        .collect();
                }
                DriverEvent::ConfigOptionUpdate { config_options, .. } => {
                    let incoming: Vec<_> = config_options
                        .iter()
                        .map(acp_config_option_to_core)
                        .collect();
                    let (merged, _, _) =
                        merge_updated_config_options(&seed.config_options, incoming, false, false);
                    let (m, md, ef) = extract_model_mode_effort_from_options(
                        &merged,
                        seed.model.clone(),
                        seed.mode.clone(),
                        seed.effort.clone(),
                    );
                    seed.config_options = merged;
                    seed.model = m;
                    seed.mode = md;
                    seed.effort = ef;
                }
                DriverEvent::CurrentModeUpdate {
                    current_mode_id, ..
                } => {
                    if !current_mode_id.trim().is_empty() {
                        for opt in &mut seed.config_options {
                            if is_mode_option(opt) {
                                opt.current_value = current_mode_id.clone();
                            }
                        }
                        seed.mode = Some(current_mode_id);
                    }
                }
                DriverEvent::CurrentModelUpdate { model_id, .. } => {
                    if !model_id.trim().is_empty() {
                        for opt in &mut seed.config_options {
                            if is_model_option(opt) {
                                opt.current_value = model_id.clone();
                            }
                        }
                        seed.model = Some(model_id);
                    }
                }
                DriverEvent::SessionInfoUpdate { title, .. } => {
                    let trimmed = title.trim();
                    if !trimmed.is_empty() {
                        session_title = Some(trimmed.to_string());
                    }
                }
                DriverEvent::UsageUpdate {
                    used,
                    size,
                    parent_tool_use_id: None,
                    ..
                } => {
                    seed.context_usage = Some(ContextUsage::new(used, size));
                }
                _ => {}
            }
        }
    }

    flush_replay_chunk(
        runtime,
        tid,
        &mut leaf_id,
        &mut pending_role,
        &mut pending_text,
        persist_history,
    )?;

    Ok(ReplayOutcome {
        leaf_id,
        seed,
        session_title,
    })
}

impl EngineRuntime {
    fn resolve_session_provider(
        &self,
        thread: &Thread,
    ) -> Result<Option<Arc<AcpProviderRuntime>>, EngineError> {
        let provider = if thread.kind == ThreadKind::Agent {
            self.resolve_runtime_for_thread(thread)?
        } else {
            self.effective_available_default_provider()
        };
        Ok(provider.filter(|p| p.acp_config(&self.cwd).is_some()))
    }
}

impl InProcessEngine {
    pub(super) async fn list_agent_sessions_impl(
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
                &self.runtime.driver_gen_seq,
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
        match driver.list_sessions(cwd_path.as_deref()).await {
            Ok(sessions) => Ok(AgentSessionListResult {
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
            Err(err)
                if matches!(err, AgentDriverError::Unsupported(_))
                    || is_unsupported_method_error(&err) =>
            {
                Ok(AgentSessionListResult {
                    supported: false,
                    provider_id: Some(provider.id.clone()),
                    sessions: Vec::new(),
                })
            }
            Err(err) => {
                let msg = format_driver_failure("ACP list_sessions failed", &err, driver.as_ref());
                provider
                    .invalidate_driver_if_dead(
                        &driver_scope_key,
                        &driver,
                        driver_gen,
                        &self.runtime.state,
                    )
                    .await;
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
            let (_, _, canonical_cwd_str, target_root_str) =
                self.resolve_canonical_dir_input(effective_cwd.as_deref())?;
            let (root_group, group_created) = self.runtime.ensure_profile_root_group(
                PathBuf::from(&canonical_cwd_str).as_path(),
                PathBuf::from(&target_root_str).as_path(),
                &profile_cfg.name,
            )?;
            if group_created {
                self.runtime.emit_group_created(&root_group);
            }
            (root_group.id, Some(canonical_cwd_str), Some(target_root_str))
        };

        let existing_threads = self.runtime.storage.list_threads().map_err(storage_err)?;
        let default_title = match explicit_title.map(str::trim).filter(|s| !s.is_empty()) {
            Some(t) => t.to_string(),
            None => self.next_child_agent_title(&existing_threads, false),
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

    pub(super) async fn resume_agent_session_impl(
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
        let anchor_thread = self
            .runtime
            .storage
            .get_thread(&anchor_tid)
            .map_err(storage_err)?
            .ok_or_else(|| EngineError::NotFound(format!("thread {thread_id}")))?;
        let resolved_cwd = canonicalize_dir_arg(cwd)?;

        let existing_threads = self.runtime.storage.list_threads().map_err(storage_err)?;
        let dedup_match = existing_threads
            .iter()
            .find(|t| t.kind == ThreadKind::Agent && t.acp_session_id.as_deref() == Some(trimmed_sid))
            .cloned();

        let (target_thread, newly_created, already_attached) = if let Some(existing) = dedup_match {
            let existing_id = existing.id.0.to_string();
            let attached = {
                let state = self.runtime.lock()?;
                state
                    .active_acp_sessions
                    .get(&existing_id)
                    .is_some_and(|s| s.session_id == trimmed_sid && !s.cmd_tx.is_closed())
            };
            (existing, false, attached)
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
                (refreshed, false, false)
            } else {
                let created = self
                    .create_resume_target_thread(&anchor_thread, resolved_cwd, title)
                    .await?;
                (created, true, false)
            }
        };

        let target_tid = target_thread.id;
        let target_id_str = target_tid.0.to_string();
        let _turn_guard = self.runtime.acquire_thread_turn_lock(&target_id_str).await?;

        let target_thread = self
            .runtime
            .storage
            .get_thread(&target_tid)
            .map_err(storage_err)?
            .ok_or_else(|| EngineError::NotFound(format!("thread {target_id_str}")))?;

        let mut replayed_title = None;
        if !already_attached {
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
                    self.runtime.emit_tui(EngineStreamEvent::ThreadTitleUpdated {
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
                &self.runtime.driver_gen_seq,
            )
            .await?;

        let session_cwd = self.runtime.resolve_thread_cwd(thread);
        let filtered_mcp =
            filter_supported_mcp_servers(&prepared.mcp_servers, caps.mcp_capabilities.as_ref());
        let persist_history = !thread_has_non_system_turns(&self.runtime, thread)?;

        if caps.load_session || caps.session_capabilities.load {
            let mut events_rx = driver.subscribe_session(session_id);
            let info = match driver
                .load_session(session_id, &session_cwd, &filtered_mcp)
                .await
            {
                Ok(info) => info,
                Err(err) => {
                    let msg =
                        format_driver_failure("ACP load_session failed", &err, driver.as_ref());
                    provider
                        .invalidate_driver_if_dead(
                            &driver_scope_key,
                            &driver,
                            driver_gen,
                            &self.runtime.state,
                        )
                        .await;
                    return Err(if matches!(err, AgentDriverError::Unsupported(_))
                        || is_unsupported_method_error(&err)
                    {
                        EngineError::Protocol(msg)
                    } else {
                        EngineError::Transport(msg)
                    });
                }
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

        let info = match driver
            .resume_session(session_id, &session_cwd, &filtered_mcp)
            .await
        {
            Ok(info) => info,
            Err(err) => {
                let msg = format_driver_failure("ACP resume_session failed", &err, driver.as_ref());
                provider
                    .invalidate_driver_if_dead(
                        &driver_scope_key,
                        &driver,
                        driver_gen,
                        &self.runtime.state,
                    )
                    .await;
                return Err(if matches!(err, AgentDriverError::Unsupported(_))
                    || is_unsupported_method_error(&err)
                {
                    EngineError::Protocol(msg)
                } else {
                    EngineError::Transport(msg)
                });
            }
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
                None,
                None,
                true,
            )
            .await?;
        Ok((info.session_id, None))
    }
}
