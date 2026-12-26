use std::sync::Arc;

use tokio::sync::mpsc;

use crate::app::{normalize_custom_name, AppAction};
use crate::engine_port::{PreferencesPort, ThreadMeta, TuiEngineEvent, TuiEnginePort};

use super::dispatch_prefs::try_dispatch_pref_action;
use super::dispatch_race::try_dispatch_race_action;
use super::dispatch_snapshots::try_dispatch_snapshot_action;
use super::dispatch_workspace::try_dispatch_workspace_action;

pub(crate) use super::local_event_types::RunnerLocalEvent;

pub(super) async fn poll_metadata_for_stream_state(
    engine: &dyn TuiEnginePort,
    local_ev_tx: &mpsc::UnboundedSender<RunnerLocalEvent>,
    skip_poll: bool,
) {
    if !skip_poll {
        poll_metadata_to_local(engine, local_ev_tx).await;
    }
}

pub(super) fn dispatch_enqueue_prompt(
    engine: Arc<dyn TuiEnginePort>,
    thread_id: String,
    prompt: String,
    attachments: Vec<grein_core::ImageAttachment>,
    local_id: Option<String>,
    local_ev_tx: mpsc::UnboundedSender<RunnerLocalEvent>,
) {
    tokio::spawn(async move {
        match engine
            .enqueue_thread_turn(&thread_id, &prompt, &attachments)
            .await
        {
            Ok(result) => {
                let _ = local_ev_tx.send(RunnerLocalEvent::PromptEnqueued {
                    thread_id,
                    local_id,
                    result,
                });
            }
            Err(err) => {
                let _ = local_ev_tx.send(RunnerLocalEvent::PromptEnqueueFailed {
                    thread_id,
                    local_id,
                    err: err.to_string(),
                });
            }
        }
    });
}

pub(super) async fn poll_metadata_to_local(
    engine: &dyn TuiEnginePort,
    local_ev_tx: &mpsc::UnboundedSender<RunnerLocalEvent>,
) {
    match engine.thread_metadata().await {
        Ok(meta) => {
            if !meta.is_empty() {
                let _ = local_ev_tx.send(RunnerLocalEvent::Engine(
                    TuiEngineEvent::ThreadMetadataUpdated { meta },
                ));
            }
        }
        Err(err) => {
            let _ = local_ev_tx.send(RunnerLocalEvent::StatusNotice(format!(
                "Metadata sync failed: {err}"
            )));
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn dispatch_action(
    engine: Arc<dyn TuiEnginePort>,
    preferences: Arc<dyn PreferencesPort>,
    preference_repo: Option<Arc<dyn grein_core::port::outbound::PreferenceRepository>>,
    action: AppAction,
    local_ev_tx: mpsc::UnboundedSender<RunnerLocalEvent>,
    err_tx: mpsc::UnboundedSender<(Option<String>, String)>,
    pty_write_tx: &mpsc::UnboundedSender<(String, Vec<u8>)>,
    is_disconnected: bool,
) {
    let skip_metadata_poll = !is_disconnected && engine.broadcasts_metadata_on_mutations();
    let action = match try_dispatch_workspace_action(
        &engine,
        action,
        &local_ev_tx,
        pty_write_tx,
        skip_metadata_poll,
    ) {
        Ok(()) => return,
        Err(rest) => rest,
    };
    let action =
        match try_dispatch_pref_action(&engine, &preferences, &preference_repo, action, &local_ev_tx)
        {
            Ok(()) => return,
            Err(rest) => rest,
        };
    let action = match try_dispatch_race_action(&engine, action, &local_ev_tx) {
        Ok(()) => return,
        Err(rest) => rest,
    };
    let action = match try_dispatch_snapshot_action(&engine, action, &local_ev_tx) {
        Ok(()) => return,
        Err(rest) => rest,
    };
    match action {
        AppAction::SendPrompt { thread_id, prompt } => {
            tokio::spawn(async move {
                match engine.enqueue_thread_turn(&thread_id, &prompt, &[]).await {
                    Ok(result) => {
                        let _ = local_ev_tx.send(RunnerLocalEvent::TurnEnqueueConfirmed {
                            thread_id,
                            raw_prompt: prompt,
                            attachment_count: 0,
                            result,
                        });
                    }
                    Err(err) => {
                        let _ = local_ev_tx.send(RunnerLocalEvent::TurnDispatchFailed {
                            thread_id,
                            raw_prompt: prompt,
                            attachment_count: 0,
                            err: err.to_string(),
                        });
                    }
                }
            });
        }
        AppAction::RunShell { thread_id, command } => {
            tokio::spawn(async move {
                if let Err(err) = engine.run_shell_command(&thread_id, &command).await {
                    let _ = err_tx.send((Some(thread_id), err.to_string()));
                }
            });
        }
        AppAction::ForkBranch { .. } => {}
        AppAction::CreateRoot { title, cwd } => {
            tokio::spawn(async move {
                match engine
                    .create_root_in_cwd(title.as_deref(), cwd.as_deref())
                    .await
                {
                    Ok(thread) => {
                        if let Some(cwd_val) = cwd {
                            let optimistic = ThreadMeta {
                                thread_id: thread.id.clone(),
                                parent_thread_id: None,
                                inherited_turn_count: 0,
                                merged: false,
                                kind: grein_core::ThreadKind::Agent,
                                cwd: Some(cwd_val.clone()),
                                git_branch: None,
                                git_remote: None,
                                git_dirty: 0,
                                custom_name: thread.custom_name.clone(),
                                agent_provider: thread.agent_provider.clone(),
                                workspace_root: Some(cwd_val),
                                ..ThreadMeta::default()
                            };
                            let _ = local_ev_tx
                                .send(RunnerLocalEvent::OptimisticThreadMeta(optimistic));
                        }
                        let _ = local_ev_tx.send(RunnerLocalEvent::Engine(
                            TuiEngineEvent::ThreadCreated { thread },
                        ));
                        poll_metadata_for_stream_state(
                            engine.as_ref(),
                            &local_ev_tx,
                            skip_metadata_poll,
                        )
                        .await;
                    }
                    Err(err) => {
                        let _ = err_tx.send((None, err.to_string()));
                    }
                }
            });
        }
        AppAction::CreateRootWithProfile {
            title,
            cwd,
            profile_id,
        } => {
            super::reconnect::dispatch_create_root_with_profile(
                engine,
                title,
                cwd,
                profile_id,
                local_ev_tx,
                err_tx,
                skip_metadata_poll,
            );
        }
        AppAction::CreateAgentThread {
            title,
            cwd,
            parent_thread_id,
            agent_provider,
        } => {
            tokio::spawn(async move {
                match engine
                    .create_agent_thread(
                        title.as_deref(),
                        cwd.as_deref(),
                        parent_thread_id.as_deref(),
                        agent_provider.as_deref(),
                    )
                    .await
                {
                    Ok(mut thread) => {
                        let resolved_provider = thread.agent_provider.clone().or(agent_provider);
                        if thread.agent_provider.is_none() {
                            thread.agent_provider = resolved_provider.clone();
                        }
                        let optimistic = ThreadMeta {
                            thread_id: thread.id.clone(),
                            parent_thread_id,
                            inherited_turn_count: 0,
                            merged: false,
                            kind: grein_core::ThreadKind::Agent,
                            cwd: cwd.clone(),
                            git_branch: None,
                            git_remote: None,
                            git_dirty: 0,
                            custom_name: thread.custom_name.clone(),
                            agent_provider: resolved_provider,
                            workspace_root: cwd,
                            ..ThreadMeta::default()
                        };
                        let _ =
                            local_ev_tx.send(RunnerLocalEvent::OptimisticThreadMeta(optimistic));
                        let _ = local_ev_tx.send(RunnerLocalEvent::Engine(
                            TuiEngineEvent::ThreadCreated { thread },
                        ));
                        poll_metadata_for_stream_state(
                            engine.as_ref(),
                            &local_ev_tx,
                            skip_metadata_poll,
                        )
                        .await;
                    }
                    Err(err) => {
                        let _ = err_tx.send((None, err.to_string()));
                    }
                }
            });
        }
        AppAction::CreateGroup {
            title,
            parent_thread_id,
        } => {
            tokio::spawn(async move {
                match engine
                    .create_group(title.as_deref(), parent_thread_id.as_deref())
                    .await
                {
                    Ok(thread) => {
                        let optimistic = ThreadMeta {
                            thread_id: thread.id.clone(),
                            parent_thread_id,
                            inherited_turn_count: 0,
                            merged: false,
                            kind: grein_core::ThreadKind::Group,
                            cwd: None,
                            git_branch: None,
                            git_remote: None,
                            git_dirty: 0,
                            custom_name: thread.custom_name.clone(),
                            agent_provider: None,
                            workspace_root: None,
                            ..ThreadMeta::default()
                        };
                        let _ =
                            local_ev_tx.send(RunnerLocalEvent::OptimisticThreadMeta(optimistic));
                        let _ = local_ev_tx.send(RunnerLocalEvent::Engine(
                            TuiEngineEvent::ThreadCreated { thread },
                        ));
                        poll_metadata_for_stream_state(
                            engine.as_ref(),
                            &local_ev_tx,
                            skip_metadata_poll,
                        )
                        .await;
                    }
                    Err(err) => {
                        let _ = local_ev_tx.send(RunnerLocalEvent::StatusNotice(format!(
                            "Create group failed: {err}"
                        )));
                    }
                }
            });
        }
        AppAction::SwitchThreadProvider {
            thread_id,
            provider,
        } => {
            tokio::spawn(async move {
                match engine.switch_thread_provider(&thread_id, &provider).await {
                    Ok(resolved) => {
                        let active_provider = if resolved.trim().is_empty() {
                            provider
                        } else {
                            resolved
                        };
                        poll_metadata_to_local(engine.as_ref(), &local_ev_tx).await;
                        let _ = local_ev_tx.send(RunnerLocalEvent::ProviderSwitched {
                            thread_id,
                            provider: active_provider,
                        });
                    }
                    Err(err) => {
                        let _ = local_ev_tx.send(RunnerLocalEvent::StatusNotice(format!(
                            "Switch provider failed: {err}"
                        )));
                    }
                }
            });
        }
        AppAction::RefreshAgentProviders => {
            tokio::spawn(async move {
                match engine.list_agent_providers().await {
                    Ok(providers) => {
                        let _ =
                            local_ev_tx.send(RunnerLocalEvent::AgentProvidersListed(providers));
                    }
                    Err(err) => {
                        let _ = local_ev_tx.send(RunnerLocalEvent::StatusNotice(format!(
                            "List agent providers failed: {err}"
                        )));
                    }
                }
            });
        }
        AppAction::SetDefaultProfile(profile_id) => {
            super::reconnect::dispatch_set_default_profile(engine, profile_id, local_ev_tx);
        }
        AppAction::RenameThread { thread_id, title } => {
            tokio::spawn(async move {
                match engine.rename_thread(&thread_id, &title).await {
                    Ok(()) => {
                        let custom_name = normalize_custom_name(Some(&title));
                        let _ = local_ev_tx.send(RunnerLocalEvent::Engine(
                            TuiEngineEvent::ThreadCustomNameUpdated {
                                thread_id,
                                custom_name,
                            },
                        ));
                    }
                    Err(err) => {
                        let _ = err_tx.send((Some(thread_id), err.to_string()));
                    }
                }
            });
        }
        AppAction::MergeBranch {
            source_thread_id,
            target_thread_id,
            summary,
        } => {
            tokio::spawn(async move {
                match engine
                    .merge_thread_with_summary(
                        &source_thread_id,
                        &target_thread_id,
                        summary.as_deref(),
                    )
                    .await
                {
                    Ok(()) => {
                        tokio::task::yield_now().await;
                        let _ = local_ev_tx.send(RunnerLocalEvent::MergeFallback {
                            thread_id: source_thread_id,
                            target_thread_id,
                            summary,
                        });
                        poll_metadata_to_local(engine.as_ref(), &local_ev_tx).await;
                    }
                    Err(err) => {
                        let _ = local_ev_tx
                            .send(RunnerLocalEvent::MergeAborted(source_thread_id.clone()));
                        let _ = err_tx.send((Some(source_thread_id), err.to_string()));
                    }
                }
            });
        }
        AppAction::DeleteThread(thread_id) => {
            tokio::spawn(async move {
                match engine.delete_thread(&thread_id).await {
                    Ok(next_active_thread_id) => {
                        let _ = local_ev_tx.send(RunnerLocalEvent::Engine(
                            TuiEngineEvent::ThreadDeleted {
                                thread_id,
                                next_active_thread_id,
                            },
                        ));
                        poll_metadata_for_stream_state(
                            engine.as_ref(),
                            &local_ev_tx,
                            skip_metadata_poll,
                        )
                        .await;
                    }
                    Err(err) => {
                        let _ = err_tx.send((Some(thread_id), err));
                    }
                }
            });
        }
        AppAction::CancelTurn { thread_id } => {
            tokio::spawn(async move {
                if let Err(err) = engine.cancel_turn(&thread_id).await {
                    let _ = err_tx.send((Some(thread_id), err.to_string()));
                }
            });
        }
        AppAction::ResolvePermission {
            request_id,
            approved,
        } => {
            let payload = crate::engine_port::PermissionDecisionPayload::simple(
                request_id, approved,
            );
            tokio::spawn(async move {
                if let Err(err) = engine.resolve_permission_decision(payload).await {
                    let _ = err_tx.send((None, err.to_string()));
                }
            });
        }
        AppAction::ResolvePermissionDecision(payload) => {
            tokio::spawn(async move {
                if let Err(err) = engine.resolve_permission_decision(payload).await {
                    let _ = err_tx.send((None, err.to_string()));
                }
            });
        }
        AppAction::OpenConfigPicker {
            thread_id,
            config_id,
        } => {
            tokio::spawn(async move {
                match engine.agent_options(&thread_id).await {
                    Ok(snapshot) => {
                        let _ = local_ev_tx.send(RunnerLocalEvent::OpenConfigPicker {
                            snapshot,
                            config_id,
                        });
                    }
                    Err(err) => {
                        let _ = local_ev_tx.send(RunnerLocalEvent::StatusNotice(format!(
                            "Failed to load options: {err}"
                        )));
                    }
                }
            });
        }
        AppAction::SetAgentConfig {
            thread_id,
            config_id,
            value,
            set_default,
        } => {
            tokio::spawn(async move {
                match engine
                    .set_agent_config(&thread_id, &config_id, &value, set_default)
                    .await
                {
                    Ok(snapshot) => {
                        let _ = local_ev_tx.send(RunnerLocalEvent::ConfigApplied {
                            snapshot,
                            config_id,
                            value,
                            set_default,
                        });
                    }
                    Err(err) => {
                        let _ = local_ev_tx.send(RunnerLocalEvent::StatusNotice(format!(
                            "Config update failed: {err}"
                        )));
                    }
                }
            });
        }
        AppAction::ApplyAgentConfigQuery {
            thread_id,
            config_id,
            query,
            set_default,
        } => {
            tokio::spawn(async move {
                match engine.agent_options(&thread_id).await {
                    Ok(snapshot) => {
                        let _ = local_ev_tx.send(RunnerLocalEvent::ResolveConfigQuery {
                            snapshot,
                            config_id,
                            query,
                            set_default,
                        });
                    }
                    Err(err) => {
                        let _ = local_ev_tx.send(RunnerLocalEvent::StatusNotice(format!(
                            "Failed to load options: {err}"
                        )));
                    }
                }
            });
        }
        AppAction::FetchAgentCommands { thread_id } => {
            tokio::spawn(async move {
                match engine.agent_options(&thread_id).await {
                    Ok(snapshot) => {
                        let _ = local_ev_tx.send(RunnerLocalEvent::CommandsFetched { snapshot });
                    }
                    Err(err) => {
                        let _ = local_ev_tx.send(RunnerLocalEvent::StatusNotice(format!(
                            "Failed to load commands: {err}"
                        )));
                    }
                }
            });
        }
        AppAction::FetchAgentOptions { thread_id } => {
            tokio::spawn(async move {
                match engine.agent_options(&thread_id).await {
                    Ok(snapshot) => {
                        let _ =
                            local_ev_tx.send(RunnerLocalEvent::AgentOptionsHydrated { snapshot });
                    }
                    Err(_) => {
                        let _ = local_ev_tx
                            .send(RunnerLocalEvent::AgentOptionsFetchFailed { thread_id });
                    }
                }
            });
        }
        AppAction::FetchProviderQuota { thread_id } => {
            tokio::spawn(async move {
                let (snapshot, error) = match engine.provider_quota(thread_id.as_deref()).await {
                    Ok(snap) => (snap, None),
                    Err(err) => (None, Some(err.to_string())),
                };
                let _ = local_ev_tx.send(RunnerLocalEvent::ProviderQuotaLoaded {
                    thread_id,
                    snapshot,
                    error,
                });
            });
        }
        AppAction::ListAgentSessions { thread_id, cwd } => {
            tokio::spawn(async move {
                match engine.list_agent_sessions(&thread_id, cwd.as_deref()).await {
                    Ok(result) => {
                        let _ = local_ev_tx.send(RunnerLocalEvent::AgentSessionsListed {
                            thread_id,
                            result,
                        });
                    }
                    Err(err) => {
                        let _ = local_ev_tx.send(RunnerLocalEvent::AgentSessionsListFailed {
                            thread_id,
                            err: err.to_string(),
                        });
                    }
                }
            });
        }
        AppAction::ResumeAgentSession {
            thread_id,
            session_id,
            cwd,
            title,
        } => {
            tokio::spawn(async move {
                match engine
                    .resume_agent_session(&thread_id, &session_id, cwd.as_deref(), title.as_deref())
                    .await
                {
                    Ok(thread) => {
                        let _ = local_ev_tx.send(RunnerLocalEvent::AgentSessionResumed {
                            thread,
                            cwd,
                        });
                        poll_metadata_to_local(engine.as_ref(), &local_ev_tx).await;
                    }
                    Err(err) => {
                        let _ = local_ev_tx.send(RunnerLocalEvent::StatusNotice(format!(
                            "Resume session failed: {err}"
                        )));
                    }
                }
            });
        }
        AppAction::FetchAutocompleteContext { cwd, generation } => {
            super::reconnect::dispatch_fetch_autocomplete_context(
                engine,
                cwd,
                generation,
                local_ev_tx,
            );
        }
        AppAction::SendPromptWithAttachments {
            thread_id,
            prompt,
            attachments,
        } => {
            tokio::spawn(async move {
                let attachment_count = attachments.len();
                match engine
                    .enqueue_thread_turn(&thread_id, &prompt, &attachments)
                    .await
                {
                    Ok(result) => {
                        let _ = local_ev_tx.send(RunnerLocalEvent::TurnEnqueueConfirmed {
                            thread_id,
                            raw_prompt: prompt,
                            attachment_count,
                            result,
                        });
                    }
                    Err(err) => {
                        let _ = local_ev_tx.send(RunnerLocalEvent::TurnDispatchFailed {
                            thread_id,
                            raw_prompt: prompt,
                            attachment_count,
                            err: err.to_string(),
                        });
                    }
                }
            });
        }
        AppAction::EnqueuePrompt {
            thread_id,
            prompt,
            attachments,
        } => {
            dispatch_enqueue_prompt(engine, thread_id, prompt, attachments, None, local_ev_tx);
        }
        AppAction::SteerPrompt {
            thread_id,
            prompt,
            attachments,
        } => {
            tokio::spawn(async move {
                if let Err(err) = engine
                    .steer_thread_turn(&thread_id, &prompt, &attachments)
                    .await
                {
                    let _ = err_tx.send((Some(thread_id), err.to_string()));
                }
            });
        }
        AppAction::PopQueuedPrompt {
            thread_id,
            queue_id,
        } => {
            tokio::spawn(async move {
                match engine.remove_queued_turn(&thread_id, &queue_id).await {
                    Ok(removed) => {
                        let _ = local_ev_tx.send(RunnerLocalEvent::QueuedPromptPopped {
                            thread_id,
                            removed,
                        });
                    }
                    Err(err) => {
                        let _ = local_ev_tx.send(RunnerLocalEvent::QueuedPromptPopFailed {
                            thread_id,
                            queue_id,
                            err: err.to_string(),
                        });
                    }
                }
            });
        }
        AppAction::EditQueuedPrompt {
            thread_id,
            queue_id,
            prompt,
        } => {
            super::dispatch_loop::spawn_edit_queued_prompt(engine, thread_id, queue_id, prompt, local_ev_tx);
        }
        AppAction::ResumeTurnQueue { thread_id } => {
            tokio::spawn(async move {
                if let Err(err) = engine.resume_turn_queue(&thread_id).await {
                    let _ = local_ev_tx.send(RunnerLocalEvent::StatusNotice(format!(
                        "Failed to resume queue: {err}"
                    )));
                }
            });
        }
        AppAction::ResetThreadSession { thread_id } => {
            tokio::spawn(async move {
                match engine.reset_thread_session(&thread_id).await {
                    Ok(()) => {
                        poll_metadata_to_local(engine.as_ref(), &local_ev_tx).await;
                    }
                    Err(err) => {
                        let _ = local_ev_tx.send(RunnerLocalEvent::StatusNotice(format!(
                            "Clear session failed: {err}"
                        )));
                    }
                }
            });
        }
        AppAction::SetThreadCwd { thread_id, path } => {
            super::reconnect::dispatch_set_thread_cwd(engine, thread_id, path, local_ev_tx);
        }
        AppAction::HydrateSession => {
            super::reconnect::dispatch_hydrate_session(engine, local_ev_tx);
        }
        AppAction::SubmitSideQuestion {
            thread_id,
            question_id,
            prompt,
            context_mode,
            acp_session_id,
        } => {
            tokio::spawn(async move {
                if let Err(err) = engine
                    .submit_side_question(
                        thread_id.as_deref(),
                        Some(&question_id),
                        &prompt,
                        context_mode,
                        acp_session_id.as_deref(),
                    )
                    .await
                {
                    let _ = local_ev_tx.send(RunnerLocalEvent::Engine(
                        TuiEngineEvent::SideQuestionError {
                            question_id,
                            message: err.to_string(),
                        },
                    ));
                }
            });
        }
        AppAction::CloseSideQuestion {
            thread_id,
            acp_session_id,
        } => {
            tokio::spawn(async move {
                let _ = engine
                    .close_side_question(thread_id.as_deref(), &acp_session_id)
                    .await;
            });
        }
        AppAction::FetchSubagentTranscript {
            thread_id,
            subagent_id,
        } => {
            super::dispatch_loop::dispatch_fetch_subagent_transcript(
                engine,
                thread_id,
                subagent_id,
                0,
                0,
                0,
                local_ev_tx,
            );
        }
        AppAction::DismissSubagent {
            thread_id,
            subagent_id,
        } => {
            tokio::spawn(async move {
                if let Err(err) = engine.dismiss_subagent(&thread_id, &subagent_id).await {
                    let _ = local_ev_tx.send(RunnerLocalEvent::StatusNotice(format!(
                        "Could not dismiss subagent: {err}"
                    )));
                    if let Ok(subagents) = engine.list_subagents().await {
                        let _ = local_ev_tx.send(RunnerLocalEvent::SubagentsListed { subagents });
                    }
                }
            });
        }
        AppAction::DismissTerminalSubagents { thread_id } => {
            tokio::spawn(async move {
                if let Err(err) = engine.dismiss_terminal_subagents(&thread_id).await {
                    let _ = local_ev_tx.send(RunnerLocalEvent::StatusNotice(format!(
                        "Could not dismiss finished subagents: {err}"
                    )));
                    if let Ok(subagents) = engine.list_subagents().await {
                        let _ = local_ev_tx.send(RunnerLocalEvent::SubagentsListed { subagents });
                    }
                }
            });
        }
        AppAction::FetchExecutionTrace { thread_id } => {
            tokio::spawn(async move {
                match engine.list_execution_spans(&thread_id).await {
                    Ok(spans) => {
                        let _ = local_ev_tx.send(RunnerLocalEvent::ExecutionTraceLoaded {
                            thread_id,
                            spans,
                        });
                    }
                    Err(err) => {
                        let _ = local_ev_tx.send(RunnerLocalEvent::ExecutionTraceLoaded {
                            thread_id,
                            spans: Vec::new(),
                        });
                        let _ = local_ev_tx.send(RunnerLocalEvent::StatusNotice(format!(
                            "Failed to load execution trace: {err}"
                        )));
                    }
                }
            });
        }
        AppAction::ExportExecutionTrace { path, spans } => {
            let count = spans.len();
            tokio::spawn(async move {
                let write_res = tokio::task::spawn_blocking(move || {
                    let ndjson =
                        grein_core::encode_spans_ndjson(&spans).map_err(std::io::Error::other)?;
                    if std::fs::symlink_metadata(&path).is_ok_and(|m| m.file_type().is_symlink()) {
                        return Err(std::io::Error::new(
                            std::io::ErrorKind::InvalidInput,
                            "Refusing to export trace through symlink",
                        ));
                    }
                    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
                        if !parent.exists() {
                            std::fs::create_dir_all(parent)?;
                        }
                    }
                    std::fs::write(&path, ndjson)?;
                    Ok::<_, std::io::Error>(path)
                })
                .await;
                match write_res {
                    Ok(Ok(saved_path)) => {
                        let _ = local_ev_tx.send(RunnerLocalEvent::StatusNotice(format!(
                            "Exported {count} spans to {}",
                            saved_path.display()
                        )));
                    }
                    Ok(Err(err)) => {
                        let _ = local_ev_tx.send(RunnerLocalEvent::StatusNotice(format!(
                            "Failed to export trace: {err}"
                        )));
                    }
                    Err(err) => {
                        let _ = local_ev_tx.send(RunnerLocalEvent::StatusNotice(format!(
                            "Failed to export trace: {err}"
                        )));
                    }
                }
            });
        }
        AppAction::CreateTerminal { .. }
        | AppAction::PtyWrite { .. }
        | AppAction::PtyResize { .. }
        | AppAction::PtySnapshot { .. }
        | AppAction::PtyScroll { .. }
        | AppAction::PtyRestart { .. }
        | AppAction::EnsureThreadWorktree { .. }
        | AppAction::ListWorktrees
        | AppAction::SwitchThreadWorktree { .. }
        | AppAction::RemoveWorktree { .. }
        | AppAction::FetchWorktreeDiff { .. }
        | AppAction::FetchWorktreeDiffStats { .. }
        | AppAction::PruneWorktrees
        | AppAction::SaveDefaultAgentProvider { .. }
        | AppAction::SaveThemePreference { .. }
        | AppAction::SaveThemeColorOverride { .. }
        | AppAction::SaveKeybindingPreference { .. }
        | AppAction::RemoveKeybindingPreference { .. }
        | AppAction::SaveUiPreference { .. }
        | AppAction::SaveChromeVisibility { .. }
        | AppAction::SaveKeymapProfile { .. }
        | AppAction::SaveBangInteractiveShell { .. }
        | AppAction::SetMouseCapture(_)
        | AppAction::CopyToClipboard { .. }
        | AppAction::PasteClipboard { .. }
        | AppAction::OpenLink { .. }
        | AppAction::StartRace { .. }
        | AppAction::PreflightRaceWinner { .. }
        | AppAction::ResolveRaceWinner { .. }
        | AppAction::CancelRace { .. }
        | AppAction::ListSnapshots { .. }
        | AppAction::CreateSnapshot { .. }
        | AppAction::PreviewSnapshotDiff { .. }
        | AppAction::RewindAndForkSnapshot { .. }
        | AppAction::RestoreSnapshot { .. }
        | AppAction::SetSnapshotPinned { .. }
        | AppAction::Scrolled { .. }
        | AppAction::None => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use crate::app::{App, ThreadItem};
    use crate::engine_port::HydratedSession;
    use crate::runner::apply_engine_event;

    struct CountingMetaEngine {
        calls: Arc<AtomicUsize>,
        meta: Vec<ThreadMeta>,
    }

    #[async_trait::async_trait]
    impl TuiEnginePort for CountingMetaEngine {
        async fn hydrate_session(&self) -> std::io::Result<HydratedSession> { unimplemented!() }
        async fn send_turn(&self, _: &str, _: &str) -> std::io::Result<()> { unimplemented!() }
        async fn fork_thread(&self, _: &str, _: &str) -> std::io::Result<String> { unimplemented!() }
        async fn merge_thread(&self, _: &str, _: &str) -> std::io::Result<()> { unimplemented!() }
        async fn resolve_permission(&self, _: &str, _: bool) -> std::io::Result<()> { unimplemented!() }
        async fn subscribe_events(&self) -> std::io::Result<mpsc::UnboundedReceiver<TuiEngineEvent>> {
            Ok(mpsc::unbounded_channel().1)
        }
        async fn thread_metadata(&self) -> Result<Vec<ThreadMeta>, String> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(self.meta.clone())
        }
    }

    fn item(id: &str) -> ThreadItem {
        ThreadItem { id: id.to_string(), title: id.to_string(), custom_name: None, anchors: Vec::new() }
    }

    #[tokio::test]
    async fn poll_metadata_for_stream_state_skips_when_connected_and_polls_when_disconnected() {
        let calls = Arc::new(AtomicUsize::new(0));
        let engine = CountingMetaEngine {
            calls: Arc::clone(&calls),
            meta: vec![ThreadMeta { thread_id: "r1".to_string(), ..ThreadMeta::default() }],
        };
        let (tx, mut rx) = mpsc::unbounded_channel();

        poll_metadata_for_stream_state(&engine, &tx, true).await;
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        assert!(rx.try_recv().is_err());

        poll_metadata_for_stream_state(&engine, &tx, false).await;
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert!(matches!(
            rx.try_recv(),
            Ok(RunnerLocalEvent::Engine(TuiEngineEvent::ThreadMetadataUpdated { ref meta }))
                if meta.len() == 1 && meta[0].thread_id == "r1"
        ));
    }

    #[test]
    fn thread_metadata_updated_prunes_orphans_rebuilds_index_and_ignores_empty_meta() {
        let mut app = App::default();
        app.thread_store.replace_threads(vec![item("r1"), item("c1"), item("c2")]);
        app.thread_store
            .authoritative_meta_ids
            .extend(["r1", "c1", "c2"].into_iter().map(str::to_string));
        app.thread_store.active_thread_id = "c1".to_string();
        app.thread_store.thread_drafts.insert("r1".to_string(), "keep".to_string());
        app.thread_store.thread_transcripts.insert("r1".to_string(), "hello".to_string());

        app.thread_store.thread_meta.insert(
            "r1".to_string(),
            ThreadMeta { thread_id: "r1".to_string(), kind: grein_core::ThreadKind::Agent, ..ThreadMeta::default() },
        );
        apply_engine_event(&mut app, TuiEngineEvent::ThreadMetadataUpdated { meta: Vec::new() });
        assert_eq!(app.thread_store.threads.len(), 3);
        assert!(app.thread_store.thread_meta.contains_key("r1"));

        apply_engine_event(
            &mut app,
            TuiEngineEvent::ThreadMetadataUpdated {
                meta: vec![ThreadMeta {
                    thread_id: "r1".to_string(),
                    kind: grein_core::ThreadKind::Agent,
                    ..ThreadMeta::default()
                }],
            },
        );
        assert_eq!(app.thread_store.threads.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(), vec!["r1"]);
        assert_eq!(app.thread_store.thread_index.get("r1"), Some(&0));
        assert!(!app.thread_store.contains_thread("c1"));
        assert!(!app.thread_store.contains_thread("c2"));
        assert_eq!(app.thread_store.active_thread_id, "r1");
        assert_eq!(app.composer.input_buffer, "keep");
        assert_eq!(app.thread_store.active_transcript_md, "hello");
    }
}

