use std::sync::Arc;

use tokio::sync::mpsc;

use crate::app::{normalize_custom_name, AppAction};
use crate::engine_port::{
    AgentOptionsSnapshot, AgentProviderInfo, AgentSessionListResult, EnqueueTurnResult,
    HydratedSession, HydratedThread, PreferencesPort, ProfileSummary, ProviderQuotaSnapshot,
    PtyScreenSnapshot, RemovedQueuedTurn, SubagentSnapshot, SubagentTranscriptSnapshot,
    ThreadMeta, TuiEngineEvent, TuiEnginePort, WorktreeEntry,
};

use super::dispatch_prefs::try_dispatch_pref_action;
use super::dispatch_workspace::try_dispatch_workspace_action;

pub(super) enum RunnerLocalEvent {
    Engine(TuiEngineEvent),
    OptimisticThreadMeta(ThreadMeta),
    StatusNotice(String),
    AgentProvidersListed(Vec<AgentProviderInfo>),
    ProfilesListed(Vec<ProfileSummary>),
    ProviderSwitched {
        thread_id: String,
        provider: String,
    },
    OpenConfigPicker {
        snapshot: AgentOptionsSnapshot,
        config_id: String,
    },
    ResolveConfigQuery {
        snapshot: AgentOptionsSnapshot,
        config_id: String,
        query: String,
        set_default: bool,
    },
    ConfigApplied {
        snapshot: AgentOptionsSnapshot,
        config_id: String,
        value: String,
        set_default: bool,
    },
    CommandsFetched {
        snapshot: AgentOptionsSnapshot,
    },
    AgentOptionsHydrated {
        snapshot: AgentOptionsSnapshot,
    },
    AgentOptionsFetchFailed {
        thread_id: String,
    },
    ProviderQuotaLoaded {
        thread_id: Option<String>,
        snapshot: Option<ProviderQuotaSnapshot>,
        error: Option<String>,
    },
    AgentSessionsListed {
        thread_id: String,
        result: AgentSessionListResult,
    },
    AgentSessionsListFailed {
        thread_id: String,
        err: String,
    },
    AgentSessionResumed {
        thread: HydratedThread,
        cwd: Option<String>,
    },
    MergeFallback {
        thread_id: String,
        target_thread_id: String,
        summary: Option<String>,
    },
    MergeAborted(String),
    PtySnapshotLoaded {
        thread_id: String,
        snapshot: PtyScreenSnapshot,
    },
    WorktreeReady {
        thread_id: String,
        path: String,
    },
    WorktreesListed(Vec<WorktreeEntry>),
    WorktreesListFailed(String),
    WorktreeSwitched {
        thread_id: String,
        path: String,
    },
    WorktreeRemoved {
        path: String,
    },
    WorktreeDiffLoaded {
        path: String,
        diff: String,
    },
    WorktreeDiffFailed {
        path: String,
        err: String,
    },
    WorktreesPruned(String),
    WorktreeDiffStatsLoaded(Vec<grein_core::WorktreeDiffStat>),
    AutocompleteContextLoaded {
        cwd: Option<String>,
        generation: u64,
        prompts: Vec<String>,
        files: Vec<String>,
    },
    SessionHydrated {
        session: HydratedSession,
        meta: Vec<ThreadMeta>,
    },
    ClipboardPasted {
        token: u64,
        target: Option<crate::app::PasteTarget>,
        prefer_image: bool,
        primary: bool,
        image: Option<grein_core::ImageAttachment>,
        text: Option<String>,
        err: Option<String>,
    },
    SubagentsListed {
        subagents: std::collections::HashMap<String, Vec<SubagentSnapshot>>,
    },
    SubagentTranscriptLoaded {
        thread_id: String,
        subagent_id: String,
        snapshot: Option<SubagentTranscriptSnapshot>,
        fetch_seq: u64,
        fetch_gen: u64,
        dispatch_id: u64,
    },
    ExecutionTraceLoaded {
        thread_id: String,
        spans: Vec<crate::engine_port::ExecutionSpan>,
    },
    TurnEnqueueConfirmed {
        thread_id: String,
        raw_prompt: String,
        attachment_count: usize,
        result: EnqueueTurnResult,
    },
    TurnDispatchFailed {
        thread_id: String,
        raw_prompt: String,
        attachment_count: usize,
        err: String,
    },
    PromptEnqueued {
        thread_id: String,
        local_id: Option<String>,
        result: EnqueueTurnResult,
    },
    PromptEnqueueFailed {
        thread_id: String,
        local_id: Option<String>,
        err: String,
    },
    QueuedPromptPopped {
        thread_id: String,
        removed: RemovedQueuedTurn,
    },
    QueuedPromptPopFailed {
        thread_id: String,
        queue_id: String,
        err: String,
    },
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

pub(super) fn dispatch_action(
    engine: Arc<dyn TuiEnginePort>,
    preferences: Arc<dyn PreferencesPort>,
    preference_repo: Option<Arc<dyn grein_core::port::outbound::PreferenceRepository>>,
    action: AppAction,
    local_ev_tx: mpsc::UnboundedSender<RunnerLocalEvent>,
    err_tx: mpsc::UnboundedSender<(Option<String>, String)>,
    pty_write_tx: &mpsc::UnboundedSender<(String, Vec<u8>)>,
) {
    let action = match try_dispatch_workspace_action(&engine, action, &local_ev_tx, pty_write_tx) {
        Ok(()) => return,
        Err(rest) => rest,
    };
    let action =
        match try_dispatch_pref_action(&engine, &preferences, &preference_repo, action, &local_ev_tx)
        {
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
                        poll_metadata_to_local(engine.as_ref(), &local_ev_tx).await;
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
                            cwd,
                            git_branch: None,
                            git_remote: None,
                            git_dirty: 0,
                            custom_name: thread.custom_name.clone(),
                            agent_provider: resolved_provider,
                            workspace_root: None,
                            ..ThreadMeta::default()
                        };
                        let _ =
                            local_ev_tx.send(RunnerLocalEvent::OptimisticThreadMeta(optimistic));
                        let _ = local_ev_tx.send(RunnerLocalEvent::Engine(
                            TuiEngineEvent::ThreadCreated { thread },
                        ));
                        poll_metadata_to_local(engine.as_ref(), &local_ev_tx).await;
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
                        poll_metadata_to_local(engine.as_ref(), &local_ev_tx).await;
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
                        poll_metadata_to_local(engine.as_ref(), &local_ev_tx).await;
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
            dispatch_fetch_subagent_transcript(
                engine,
                thread_id,
                subagent_id,
                0,
                0,
                0,
                local_ev_tx,
            );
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
        | AppAction::Scrolled { .. }
        | AppAction::None => {}
    }
}

pub(super) fn dispatch_fetch_subagent_transcript(
    engine: Arc<dyn TuiEnginePort>,
    thread_id: String,
    subagent_id: String,
    fetch_seq: u64,
    fetch_gen: u64,
    dispatch_id: u64,
    local_ev_tx: mpsc::UnboundedSender<RunnerLocalEvent>,
) {
    tokio::spawn(async move {
        match engine.subagent_transcript(&thread_id, &subagent_id).await {
            Ok(snapshot) => {
                let _ = local_ev_tx.send(RunnerLocalEvent::SubagentTranscriptLoaded {
                    thread_id,
                    subagent_id,
                    snapshot,
                    fetch_seq,
                    fetch_gen,
                    dispatch_id,
                });
            }
            Err(err) => {
                let _ = local_ev_tx.send(RunnerLocalEvent::SubagentTranscriptLoaded {
                    thread_id,
                    subagent_id,
                    snapshot: None,
                    fetch_seq,
                    fetch_gen,
                    dispatch_id,
                });
                let _ = local_ev_tx.send(RunnerLocalEvent::StatusNotice(format!(
                    "Failed to load subagent transcript: {err}"
                )));
            }
        }
    });
}

