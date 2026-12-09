use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use tokio::sync::mpsc;

use crate::app::{normalize_custom_name, App, AppAction};
use crate::engine_port::{
    AgentOptionsSnapshot, AgentProviderInfo, AgentSessionListResult, HydratedSession,
    HydratedThread, PreferencesPort, ProfileSummary, PtyScreenSnapshot, ThreadMeta, TuiEngineEvent,
    TuiEnginePort, WorktreeEntry,
};

use super::dispatch_prefs::try_dispatch_pref_action;
use super::dispatch_workspace::try_dispatch_workspace_action;
use super::engine_events::apply_engine_event;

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
    AutocompleteContextLoaded {
        cwd: Option<String>,
        prompts: Vec<String>,
        files: Vec<String>,
    },
    SessionHydrated {
        session: HydratedSession,
        meta: Vec<ThreadMeta>,
    },
    ClipboardPasted {
        prefer_image: bool,
        primary: bool,
        image: Option<grein_core::ImageAttachment>,
        text: Option<String>,
        err: Option<String>,
    },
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

fn dispatch_action(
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
                if let Err(err) = engine.send_turn(&thread_id, &prompt).await {
                    let _ = err_tx.send((Some(thread_id), err.to_string()));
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
                if let Ok(snapshot) = engine.agent_options(&thread_id).await {
                    let _ = local_ev_tx.send(RunnerLocalEvent::AgentOptionsHydrated { snapshot });
                }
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
        AppAction::FetchAutocompleteContext { cwd } => {
            super::reconnect::dispatch_fetch_autocomplete_context(engine, cwd, local_ev_tx);
        }
        AppAction::SendPromptWithAttachments {
            thread_id,
            prompt,
            attachments,
        } => {
            tokio::spawn(async move {
                if let Err(err) = engine
                    .send_turn_with_attachments(&thread_id, &prompt, &attachments)
                    .await
                {
                    let _ = err_tx.send((Some(thread_id), err.to_string()));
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
        | AppAction::Scrolled { .. }
        | AppAction::None => {}
    }
}

pub(super) struct RunnerDispatchPorts {
    pub(super) engine: Arc<dyn TuiEnginePort>,
    pub(super) preferences: Arc<dyn PreferencesPort>,
    pub(super) local_ev_tx: mpsc::UnboundedSender<RunnerLocalEvent>,
    pub(super) err_tx: mpsc::UnboundedSender<(Option<String>, String)>,
    pub(super) pty_write_tx: mpsc::UnboundedSender<(String, Vec<u8>)>,
    pub(super) mouse_capture: Option<super::MouseCaptureCallback>,
}

#[derive(Default)]
pub(super) struct RunnerDispatchState {
    pub(super) pending_local_merges: HashMap<String, usize>,
    pub(super) clipboard_tasks: Vec<tokio::task::JoinHandle<()>>,
    pub(super) paste_deadline: Option<tokio::time::Instant>,
    pub(super) requested_agent_options: HashSet<String>,
}

pub(super) fn drain_pending_actions(
    app: &mut App,
    ports: &RunnerDispatchPorts,
    state: &mut RunnerDispatchState,
) {
    state.clipboard_tasks.retain(|h| !h.is_finished());
    let preference_repo = app.services.preference_repo.clone();
    while let Some(action) = app.pending_actions.pop_front() {
        if let AppAction::SetMouseCapture(enabled) = action {
            if let Some(ref cb) = ports.mouse_capture {
                if let Err(err) = cb(enabled) {
                    let _ = ports.local_ev_tx.send(RunnerLocalEvent::StatusNotice(format!(
                        "Mouse capture failed: {err}"
                    )));
                }
            }
            continue;
        }
        if let AppAction::CopyToClipboard {
            kind,
            text,
            osc52_copied,
        } = action
        {
            state
                .clipboard_tasks
                .push(super::dispatch_clipboard::spawn_copy_to_clipboard(
                    Arc::clone(&app.services.clipboard),
                    kind,
                    text,
                    osc52_copied,
                    ports.local_ev_tx.clone(),
                ));
            continue;
        }
        if let AppAction::PasteClipboard {
            prefer_image,
            primary,
        } = action
        {
            state
                .clipboard_tasks
                .push(super::dispatch_clipboard::spawn_paste_clipboard(
                    Arc::clone(&app.services.clipboard),
                    prefer_image,
                    primary,
                    ports.local_ev_tx.clone(),
                ));
            state.paste_deadline =
                Some(tokio::time::Instant::now() + std::time::Duration::from_millis(50));
            continue;
        }
        if let AppAction::ForkBranch {
            source_thread_id,
            title,
        } = action
        {
            let parent_cwd = app.effective_thread_cwd(&source_thread_id);
            let parent_workspace_root = app
                .thread_meta
                .get(&source_thread_id)
                .and_then(|m| m.workspace_root.clone())
                .or_else(|| parent_cwd.clone());
            super::reconnect::dispatch_fork_branch(
                Arc::clone(&ports.engine),
                source_thread_id,
                title,
                parent_cwd,
                parent_workspace_root,
                ports.local_ev_tx.clone(),
                ports.err_tx.clone(),
            );
            continue;
        }
        if let AppAction::ResetThreadSession { ref thread_id } = action {
            state.requested_agent_options.remove(thread_id);
        }
        if let AppAction::MergeBranch {
            ref source_thread_id,
            ..
        } = action
        {
            *state
                .pending_local_merges
                .entry(source_thread_id.clone())
                .or_default() += 1;
        }
        dispatch_action(
            Arc::clone(&ports.engine),
            Arc::clone(&ports.preferences),
            preference_repo.clone(),
            action,
            ports.local_ev_tx.clone(),
            ports.err_tx.clone(),
            &ports.pty_write_tx,
        );
    }
}

pub(super) fn cache_snapshot_options(app: &mut App, snapshot: &AgentOptionsSnapshot) {
    if !snapshot.config_options.is_empty() {
        apply_engine_event(
            app,
            TuiEngineEvent::AgentConfigUpdated {
                thread_id: snapshot.thread_id.clone(),
                config_options: snapshot.config_options.clone(),
            },
        );
    }
    if !snapshot.available_commands.is_empty() {
        apply_engine_event(
            app,
            TuiEngineEvent::AgentCommandsUpdated {
                thread_id: snapshot.thread_id.clone(),
                commands: snapshot.available_commands.clone(),
            },
        );
    }
}

pub(super) fn handle_streamed_engine_event(
    app: &mut App,
    event: TuiEngineEvent,
    pending_local_merges: &mut HashMap<String, usize>,
) {
    if let TuiEngineEvent::ThreadMerged { ref thread_id, .. } = event {
        if let Some(cnt) = pending_local_merges.get_mut(thread_id) {
            if *cnt > 0 {
                *cnt -= 1;
            }
        }
    }
    apply_engine_event(app, event);
}
