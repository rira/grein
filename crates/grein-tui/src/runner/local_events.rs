use tokio::sync::mpsc;

use crate::app::render_cache::StatusNoticeKind;
use crate::app::{find_config_option, match_config_choice, App, AppAction, UnreadBadge};
use crate::engine_port::{ProviderQuotaSnapshot, ThreadMeta, TuiEngineEvent};

use super::dispatch_loop::{cache_snapshot_options, handle_streamed_engine_event, RunnerDispatchState};
use super::dispatch::RunnerLocalEvent;
use super::engine_events::{apply_engine_event, apply_resumed_thread};
use super::reconnect;
use super::transcript_sync::{ensure_paragraph_break, sync_thread_blocks_md, with_thread_transcript_mut};
use super::tree_order::rebuild_tree_nodes as rebuild_nodes;

pub(super) fn process_streamed_engine_event(
    app: &mut App,
    event: TuiEngineEvent,
    dispatch_state: &mut RunnerDispatchState,
) {
    if let TuiEngineEvent::ThreadDeleted { ref thread_id, .. } = event {
        dispatch_state.requested_agent_options.remove(thread_id);
    }
    handle_streamed_engine_event(
        app,
        event,
        &mut dispatch_state.pending_local_merges,
        &mut dispatch_state.fallback_applied_merges,
    );
}

pub(super) fn apply_runner_error(app: &mut App, thread_id_opt: Option<String>, message: String) {
    let target_thread = thread_id_opt.unwrap_or_else(|| app.thread_store.active_thread_id.clone());
    app.thread_store.streaming_assistant_threads.remove(&target_thread);
    app.thread_store.thread_thoughts.remove(&target_thread);
    app.thread_store.thread_active_tool.remove(&target_thread);
    app.thread_store.thread_active_tools.remove(&target_thread);
    app.thread_store.thread_turn_started_ms.remove(&target_thread);
    app.thread_store.thread_statuses
        .insert(target_thread.clone(), "error".to_string());
    app.dopamine.turn_metrics.clear_thread(&target_thread);
    if target_thread != app.thread_store.active_thread_id {
        app.mark_unread_badge(&target_thread, UnreadBadge::Attention);
    }
    app.set_persistent_notice(format!("Error: {message}"));
    with_thread_transcript_mut(app, &target_thread, |buf| {
        ensure_paragraph_break(buf);
        buf.push_str(&format!("Error: {message}\n\n"));
    });
    app.thread_store.thread_blocks
        .entry(target_thread.clone())
        .or_default()
        .push_error(message);
    sync_thread_blocks_md(app, &target_thread);
    if target_thread == app.thread_store.active_thread_id {
        app.sync_anchors();
    }
}

pub(super) fn process_runner_local_event(
    app: &mut App,
    local_event: RunnerLocalEvent,
    engine_events: &mut mpsc::UnboundedReceiver<TuiEngineEvent>,
    dispatch_state: &mut RunnerDispatchState,
) {
    match local_event {
        RunnerLocalEvent::Engine(event) => apply_engine_event(app, event),
        RunnerLocalEvent::OptimisticThreadMeta(meta) => {
            if let Some(existing) = app.thread_store.thread_meta.get_mut(&meta.thread_id) {
                let mut changed = false;
                if existing.kind == grein_core::ThreadKind::Agent
                    && meta.kind != grein_core::ThreadKind::Agent
                {
                    existing.kind = meta.kind;
                    changed = true;
                }
                if existing.parent_thread_id.is_none() && meta.parent_thread_id.is_some() {
                    existing.parent_thread_id = meta.parent_thread_id;
                    changed = true;
                }
                if existing.cwd.is_none() && meta.cwd.is_some() {
                    existing.cwd = meta.cwd;
                    changed = true;
                }
                if existing.workspace_root.is_none() && meta.workspace_root.is_some() {
                    existing.workspace_root = meta.workspace_root;
                    changed = true;
                }
                if existing.agent_provider.is_none() && meta.agent_provider.is_some() {
                    existing.agent_provider = meta.agent_provider;
                    changed = true;
                }
                if existing.profile_id.is_none() && meta.profile_id.is_some() {
                    existing.profile_id = meta.profile_id;
                    changed = true;
                }
                if changed {
                    let active = app.thread_store.active_thread_id.clone();
                    app.unfold_ancestors_for(&active);
                    rebuild_nodes(app);
                    app.sync_focus_for_active_thread();
                    app.maybe_request_pty_snapshot(&active);
                    let prev_cwd = app.composer.last_autocomplete_cwd.clone();
                    app.refresh_autocomplete_context_for_active(prev_cwd);
                }
            } else {
                app.thread_store.thread_meta.insert(meta.thread_id.clone(), meta);
                let active = app.thread_store.active_thread_id.clone();
                app.unfold_ancestors_for(&active);
                rebuild_nodes(app);
                app.sync_focus_for_active_thread();
                app.maybe_request_pty_snapshot(&active);
                let prev_cwd = app.composer.last_autocomplete_cwd.clone();
                app.refresh_autocomplete_context_for_active(prev_cwd);
            }
        }
        RunnerLocalEvent::StatusNotice(notice) => {
            if notice.starts_with("Copied ") {
                app.set_positive_toast(notice);
            } else {
                app.set_persistent_notice(notice);
            }
        }
        RunnerLocalEvent::AgentProvidersListed(providers) => {
            app.set_agent_providers(providers);
        }
        RunnerLocalEvent::ProfilesListed(profiles) => {
            app.set_profiles(profiles);
        }
        RunnerLocalEvent::ProviderSwitched { thread_id, provider } => {
            let label = app
                .ui_prefs.agent_providers
                .iter()
                .find(|p| p.id.eq_ignore_ascii_case(&provider))
                .map(|p| p.display_name.clone())
                .unwrap_or_else(|| provider.clone());
            app.thread_store.thread_meta
                .entry(thread_id.clone())
                .and_modify(|m| m.agent_provider = Some(provider.clone()))
                .or_insert_with(|| ThreadMeta {
                    thread_id,
                    agent_provider: Some(provider),
                    ..ThreadMeta::default()
                });
            app.set_positive_toast(format!("Switched agent to {label}"));
        }
        RunnerLocalEvent::PtySnapshotLoaded { thread_id, snapshot } => {
            apply_engine_event(
                app,
                TuiEngineEvent::PtyScreenUpdated { thread_id, snapshot },
            );
        }
        RunnerLocalEvent::WorktreeReady { thread_id, path } => {
            if let Some(meta) = app.thread_store.thread_meta.get_mut(&thread_id) {
                meta.cwd = Some(path.clone());
            }
            app.set_positive_toast(format!("Worktree ready: {path}"));
            if thread_id == app.thread_store.active_thread_id {
                if app.composer.last_autocomplete_cwd.as_deref() != Some(path.as_str()) {
                    app.composer.autocomplete_workspace_files.clear();
                    app.composer.composer_completion = None;
                    app.composer.last_autocomplete_cwd = Some(path.clone());
                }
                app.queue_autocomplete_context_fetch(Some(path));
            }
        }
        RunnerLocalEvent::WorktreesListed(entries) => {
            app.worktree_panel.worktree_list_in_flight = false;
            app.worktree_panel.worktrees = entries;
            app.clamp_worktree_selection();
            app.sync_worktree_autocomplete(false);
            app.maybe_fetch_selected_worktree_diff(false);
            if app.interaction.status_notice.as_deref() == Some("Refreshing worktrees...") {
                app.clear_status_notice();
            }
        }
        RunnerLocalEvent::WorktreesListFailed(err) => {
            app.worktree_panel.worktree_list_in_flight = false;
            app.set_persistent_notice(format!("List worktrees failed: {err}"));
        }
        RunnerLocalEvent::WorktreeSwitched { thread_id, path } => {
            if let Some(meta) = app.thread_store.thread_meta.get_mut(&thread_id) {
                meta.cwd = Some(path.clone());
            }
            if thread_id == app.thread_store.active_thread_id {
                if app.composer.last_autocomplete_cwd.as_deref() != Some(path.as_str()) {
                    app.composer.autocomplete_workspace_files.clear();
                    app.composer.composer_completion = None;
                    app.composer.last_autocomplete_cwd = Some(path.clone());
                }
                app.queue_autocomplete_context_fetch(Some(path.clone()));
            }
            app.set_positive_toast(format!("Switched worktree: {path}"));
        }
        RunnerLocalEvent::WorktreeRemoved { path } => {
            app.worktree_panel.worktrees.retain(|w| w.path != path);
            app.clamp_worktree_selection();
            if app.worktree_panel.worktree_diff_path.as_deref() == Some(path.as_str()) {
                app.worktree_panel.worktree_diff_path = None;
                app.worktree_panel.worktree_diff_preview.clear();
                app.worktree_panel.worktree_diff_scroll = 0;
                app.worktree_panel.worktree_diff_max_scroll = 0;
            }
            app.maybe_fetch_selected_worktree_diff(false);
            app.set_positive_toast(format!("Deleted worktree: {path}"));
        }
        RunnerLocalEvent::WorktreeDiffLoaded { path, diff } => {
            if app.worktree_panel.worktree_diff_in_flight.as_deref() == Some(path.as_str()) {
                app.worktree_panel.worktree_diff_in_flight = None;
            }
            if app.worktree_panel.worktree_diff_path.as_deref() == Some(path.as_str()) {
                app.worktree_panel.worktree_diff_preview = diff;
                app.worktree_panel.worktree_diff_scroll = 0;
                app.worktree_panel.worktree_diff_max_scroll = 0;
            }
        }
        RunnerLocalEvent::WorktreeDiffFailed { path, err } => {
            if app.worktree_panel.worktree_diff_in_flight.as_deref() == Some(path.as_str()) {
                app.worktree_panel.worktree_diff_in_flight = None;
            }
            if app.worktree_panel.worktree_diff_path.as_deref() == Some(path.as_str()) {
                app.worktree_panel.worktree_diff_preview = format!("Diff unavailable: {err}");
            }
        }
        RunnerLocalEvent::WorktreesPruned(summary) => {
            let msg = if summary.trim().is_empty() {
                "Pruned stale worktrees".to_string()
            } else {
                summary
            };
            app.set_positive_toast(msg);
        }
        RunnerLocalEvent::AutocompleteContextLoaded {
            cwd,
            generation,
            prompts,
            files,
        } => {
            reconnect::apply_autocomplete_context_loaded(app, cwd, generation, prompts, files);
        }
        RunnerLocalEvent::SessionHydrated { session, meta } => {
            dispatch_state.requested_agent_options.clear();
            reconnect::apply_reconnected_session(app, &session, meta);
        }
        RunnerLocalEvent::ClipboardPasted {
            token,
            target,
            prefer_image,
            primary,
            image,
            text,
            err,
        } => {
            if dispatch_state
                .paste_deadline
                .is_some_and(|(active_token, _)| active_token == token)
            {
                dispatch_state.paste_deadline = None;
            }
            if let Some(target) = target {
                app.apply_clipboard_pasted_for_target(
                    &target,
                    prefer_image,
                    primary,
                    image,
                    text,
                    err,
                );
            } else {
                app.apply_clipboard_pasted(prefer_image, primary, image, text, err);
            }
        }
        RunnerLocalEvent::OpenConfigPicker {
            snapshot,
            config_id,
        } => {
            cache_snapshot_options(app, &snapshot);
            app.open_config_picker_from_options(&snapshot.thread_id, &config_id);
        }
        RunnerLocalEvent::ResolveConfigQuery {
            snapshot,
            config_id,
            query,
            set_default,
        } => {
            cache_snapshot_options(app, &snapshot);
            let tid = snapshot.thread_id.clone();
            if let Some(opt) = app
                .thread_store.thread_config_options
                .get(&tid)
                .and_then(|opts| find_config_option(opts, &config_id))
                .cloned()
            {
                if opt.options.is_empty() {
                    app.pending_actions.push_back(AppAction::SetAgentConfig {
                        thread_id: tid,
                        config_id: opt.id,
                        value: query,
                        set_default,
                    });
                } else if let Some(choice) = match_config_choice(&opt.options, &query) {
                    app.pending_actions.push_back(AppAction::SetAgentConfig {
                        thread_id: tid,
                        config_id: opt.id,
                        value: choice.value.clone(),
                        set_default,
                    });
                } else {
                    app.set_persistent_notice(format!("No {} option matching '{query}'", opt.name));
                }
            } else {
                app.set_persistent_notice(format!("Option '{config_id}' not exposed by agent"));
            }
        }
        RunnerLocalEvent::ConfigApplied {
            snapshot,
            config_id,
            value,
            set_default,
        } => {
            cache_snapshot_options(app, &snapshot);
            let tid = if snapshot.thread_id.is_empty() {
                app.thread_store.active_thread_id.clone()
            } else {
                snapshot.thread_id
            };
            if snapshot.config_options.is_empty() {
                if let Some(opts) = app.thread_store.thread_config_options.get_mut(&tid) {
                    if let Some(opt) = opts.iter_mut().find(|o| o.id == config_id) {
                        opt.current_value = value.clone();
                    }
                    let cloned = opts.clone();
                    app.sync_agent_meta_from_config_options(&tid, &cloned);
                }
            }
            let scope = if set_default { "default" } else { "branch" };
            app.set_positive_toast(format!("Set {config_id} = {value} ({scope})"));
        }
        RunnerLocalEvent::CommandsFetched { snapshot } => {
            cache_snapshot_options(app, &snapshot);
            let tid = snapshot.thread_id.clone();
            app.record_agent_commands_note(&tid, &snapshot.available_commands);
        }
        RunnerLocalEvent::AgentOptionsHydrated { snapshot } => {
            cache_snapshot_options(app, &snapshot);
        }
        RunnerLocalEvent::AgentSessionsListed { thread_id, result } => {
            app.apply_agent_sessions_listed(&thread_id, result);
        }
        RunnerLocalEvent::AgentSessionsListFailed { thread_id, err } => {
            app.apply_agent_sessions_list_failed(&thread_id, err);
        }
        RunnerLocalEvent::AgentSessionResumed { thread, cwd } => {
            apply_resumed_thread(app, thread, cwd);
        }
        RunnerLocalEvent::MergeFallback {
            thread_id,
            target_thread_id,
            summary,
        } => {
            while let Ok(ev) = engine_events.try_recv() {
                process_streamed_engine_event(app, ev, dispatch_state);
            }
            if let Some(cnt) = dispatch_state.pending_local_merges.get_mut(&thread_id) {
                if *cnt > 0 {
                    *cnt -= 1;
                    *dispatch_state
                        .fallback_applied_merges
                        .entry(thread_id.clone())
                        .or_insert(0) += 1;
                    apply_engine_event(
                        app,
                        TuiEngineEvent::ThreadMerged {
                            thread_id,
                            target_thread_id,
                            summary: summary.unwrap_or_default(),
                            source_title: None,
                            git_branch: None,
                            diff_stats: None,
                        },
                    );
                }
            }
        }
        RunnerLocalEvent::MergeAborted(thread_id) => {
            if let Some(cnt) = dispatch_state.pending_local_merges.get_mut(&thread_id) {
                if *cnt > 0 {
                    *cnt -= 1;
                }
            }
        }
        RunnerLocalEvent::ProviderQuotaLoaded {
            thread_id,
            snapshot,
            error,
        } => {
            apply_provider_quota_loaded(app, thread_id, snapshot, error);
        }
    }
}

fn format_quota_reset_utc(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some((date, time_raw)) = trimmed.split_once('T') {
        let hm = time_raw
            .trim_end_matches('Z')
            .split(':')
            .take(2)
            .collect::<Vec<_>>();
        if hm.len() == 2 && date.len() == 10 {
            return format!("{date} {}:{} UTC", hm[0], hm[1]);
        }
    }
    trimmed.to_string()
}

fn format_provider_quota_summary(snapshot: &ProviderQuotaSnapshot) -> (String, String) {
    let mut group_parts = Vec::with_capacity(snapshot.groups.len());
    for group in &snapshot.groups {
        let mut bucket_parts = Vec::with_capacity(group.buckets.len());
        for bucket in &group.buckets {
            let pct = (bucket.remaining_fraction.clamp(0.0, 1.0) * 100.0).round() as u64;
            let label = match bucket.window.as_str() {
                "weekly" => "Weekly",
                "5h" => "5h",
                other if !other.is_empty() => other,
                _ => bucket.name.as_str(),
            };
            match bucket.reset_time.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                Some(ts) => {
                    let formatted = format_quota_reset_utc(ts);
                    bucket_parts.push(format!("{label} {pct}% left (resets {formatted})"));
                }
                None => bucket_parts.push(format!("{label} {pct}% left")),
            }
        }
        group_parts.push(format!("{}: {}", group.name, bucket_parts.join(", ")));
    }
    let header = if snapshot.provider_display_name.trim().is_empty() {
        "Quota".to_string()
    } else {
        format!("Quota ({})", snapshot.provider_display_name)
    };
    let status = format!("{header}: {}", group_parts.join(" | "));
    let note = format!("{header}: {}", group_parts.join(" · "));
    (status, note)
}

fn apply_provider_quota_loaded(
    app: &mut App,
    thread_id: Option<String>,
    snapshot: Option<ProviderQuotaSnapshot>,
    error: Option<String>,
) {
    let target_id = match thread_id.filter(|s| !s.is_empty()) {
        Some(tid) => {
            if !app.thread_store.threads.iter().any(|t| t.id == tid) {
                return;
            }
            tid
        }
        None => app.thread_store.active_thread_id.clone(),
    };

    if let Some(snap) = snapshot.filter(|s| !s.groups.is_empty()) {
        let (status, note) = format_provider_quota_summary(&snap);
        app.set_typed_notice(StatusNoticeKind::Info, status, None);
        if !target_id.is_empty() {
            app.append_local_join_note(&target_id, note);
        }
    } else if let Some(err) = error.filter(|s| !s.trim().is_empty()) {
        let msg = format!("Quota unavailable: {err}");
        app.set_typed_notice(StatusNoticeKind::Warning, msg.clone(), None);
        if !target_id.is_empty() {
            app.append_local_join_note(&target_id, msg);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{FocusedPane, PasteModalTag, PasteTarget};
    use tokio::sync::mpsc;

    #[test]
    fn overlapping_clipboard_paste_tokens_do_not_clear_newer_deadline() {
        let mut app = App::new();
        app.thread_store.active_thread_id = "a1".to_string();
        app.interaction.focused_pane = FocusedPane::Composer;
        let target = app.capture_paste_target();

        let (_tx, mut rx) = mpsc::unbounded_channel();
        let mut state = RunnerDispatchState {
            paste_token_seq: 2,
            paste_deadline: Some((
                2,
                tokio::time::Instant::now() + std::time::Duration::from_millis(50),
            )),
            ..RunnerDispatchState::default()
        };

        process_runner_local_event(
            &mut app,
            RunnerLocalEvent::ClipboardPasted {
                token: 1,
                target: Some(PasteTarget {
                    target_thread_id: "a1".to_string(),
                    target_pane: FocusedPane::Composer,
                    modal_tag: PasteModalTag::None,
                    generation: target.generation,
                }),
                prefer_image: false,
                primary: false,
                image: None,
                text: Some("first".to_string()),
                err: None,
            },
            &mut rx,
            &mut state,
        );
        assert!(
            matches!(state.paste_deadline, Some((2, _))),
            "stale token 1 completion must not clear active deadline for token 2"
        );

        process_runner_local_event(
            &mut app,
            RunnerLocalEvent::ClipboardPasted {
                token: 2,
                target: Some(target),
                prefer_image: false,
                primary: false,
                image: None,
                text: Some("second".to_string()),
                err: None,
            },
            &mut rx,
            &mut state,
        );
        assert!(state.paste_deadline.is_none());
        assert_eq!(app.composer.input_buffer, "firstsecond");
    }

    #[tokio::test]
    async fn save_chrome_visibility_without_preference_repo_emits_error_notice() {
        use crate::engine_port::{HydratedSession, TuiEnginePort};
        use std::sync::Arc;

        struct StubEngine;
        #[async_trait::async_trait]
        impl TuiEnginePort for StubEngine {
            async fn hydrate_session(&self) -> std::io::Result<HydratedSession> {
                Ok(HydratedSession {
                    active_thread_id: String::new(),
                    threads: Vec::new(),
                })
            }
            async fn thread_metadata(&self) -> Result<Vec<ThreadMeta>, String> {
                Ok(Vec::new())
            }
            async fn send_turn(&self, _tid: &str, _p: &str) -> std::io::Result<()> {
                Ok(())
            }
            async fn fork_thread(&self, _tid: &str, _a: &str) -> std::io::Result<String> {
                Ok(String::new())
            }
            async fn merge_thread(&self, _s: &str, _t: &str) -> std::io::Result<()> {
                Ok(())
            }
            async fn resolve_permission(&self, _r: &str, _a: bool) -> std::io::Result<()> {
                Ok(())
            }
            async fn subscribe_events(
                &self,
            ) -> std::io::Result<mpsc::UnboundedReceiver<TuiEngineEvent>> {
                let (_tx, rx) = mpsc::unbounded_channel();
                Ok(rx)
            }
        }

        let app = App::new();
        let engine: Arc<dyn TuiEnginePort> = Arc::new(StubEngine);
        let prefs = Arc::clone(&app.services.preferences);
        let (local_tx, mut local_rx) = mpsc::unbounded_channel();
        let res = super::super::dispatch_prefs::try_dispatch_pref_action(
            &engine,
            &prefs,
            &None,
            AppAction::SaveChromeVisibility {
                prefs: grein_core::ChromeVisibilityPrefs::default(),
            },
            &local_tx,
        );
        assert!(res.is_ok());
        let ev = tokio::time::timeout(std::time::Duration::from_millis(500), local_rx.recv())
            .await
            .expect("SaveChromeVisibility without preference_repo must emit a StatusNotice instead of silently dropping")
            .expect("channel open");
        assert!(matches!(ev, RunnerLocalEvent::StatusNotice(msg) if msg.contains("chrome visibility")));
    }

    #[tokio::test]
    async fn concurrent_native_clipboard_copies_run_in_dispatch_order() {
        use crate::clipboard::ClipboardPort;
        use crate::engine_port::{HydratedSession, TuiEnginePort};
        use std::sync::{Arc, Mutex};

        struct OrderedClipboard {
            writes: Arc<Mutex<Vec<String>>>,
            first_started_tx: tokio::sync::mpsc::UnboundedSender<()>,
            first_release_rx: Mutex<Option<std::sync::mpsc::Receiver<()>>>,
        }

        impl ClipboardPort for OrderedClipboard {
            fn copy(&self, text: &str) -> Result<String, String> {
                self.copy_native_only(text)
            }
            fn copy_native_only(&self, text: &str) -> Result<String, String> {
                if text == "first" {
                    let _ = self.first_started_tx.send(());
                    if let Some(rx) = self.first_release_rx.lock().unwrap().take() {
                        let _ = rx.recv_timeout(std::time::Duration::from_secs(2));
                    }
                }
                self.writes.lock().unwrap().push(text.to_string());
                Ok("mock".to_string())
            }
            fn copy_osc52_only(&self, _text: &str) -> bool {
                true
            }
            fn read_clipboard(&self) -> Result<String, String> {
                Ok(String::new())
            }
            fn read_primary(&self) -> Result<String, String> {
                Ok(String::new())
            }
        }

        struct StubEngine;
        #[async_trait::async_trait]
        impl TuiEnginePort for StubEngine {
            async fn hydrate_session(&self) -> std::io::Result<HydratedSession> {
                Ok(HydratedSession {
                    active_thread_id: String::new(),
                    threads: Vec::new(),
                })
            }
            async fn thread_metadata(&self) -> Result<Vec<ThreadMeta>, String> {
                Ok(Vec::new())
            }
            async fn send_turn(&self, _tid: &str, _p: &str) -> std::io::Result<()> {
                Ok(())
            }
            async fn fork_thread(&self, _tid: &str, _a: &str) -> std::io::Result<String> {
                Ok(String::new())
            }
            async fn merge_thread(&self, _s: &str, _t: &str) -> std::io::Result<()> {
                Ok(())
            }
            async fn resolve_permission(&self, _r: &str, _a: bool) -> std::io::Result<()> {
                Ok(())
            }
            async fn subscribe_events(
                &self,
            ) -> std::io::Result<mpsc::UnboundedReceiver<TuiEngineEvent>> {
                let (_tx, rx) = mpsc::unbounded_channel();
                Ok(rx)
            }
        }

        let writes = Arc::new(Mutex::new(Vec::new()));
        let (first_started_tx, mut first_started_rx) = mpsc::unbounded_channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let clip = Arc::new(OrderedClipboard {
            writes: Arc::clone(&writes),
            first_started_tx,
            first_release_rx: Mutex::new(Some(release_rx)),
        });

        let mut app = App::with_services(crate::app::TuiServices::default().with_clipboard(clip));
        let engine: Arc<dyn TuiEnginePort> = Arc::new(StubEngine);
        let (local_ev_tx, _local_ev_rx) = mpsc::unbounded_channel();
        let (err_tx, _err_rx) = mpsc::unbounded_channel();
        let (pty_write_tx, _pty_write_rx) = mpsc::unbounded_channel();
        let ports = super::super::dispatch_loop::RunnerDispatchPorts {
            engine: Arc::clone(&engine),
            preferences: Arc::clone(&app.services.preferences),
            local_ev_tx,
            err_tx,
            pty_write_tx,
            mouse_capture: None,
        };
        let mut state = RunnerDispatchState::default();

        app.pending_actions.push_back(AppAction::CopyToClipboard {
            kind: "msg".to_string(),
            text: "first".to_string(),
            osc52_copied: true,
        });
        app.pending_actions.push_back(AppAction::CopyToClipboard {
            kind: "msg".to_string(),
            text: "second".to_string(),
            osc52_copied: true,
        });
        super::super::dispatch_loop::drain_pending_actions(&mut app, &ports, &mut state);

        tokio::time::timeout(std::time::Duration::from_secs(1), first_started_rx.recv())
            .await
            .expect("first copy started")
            .unwrap();
        // Give unserialized second copy a chance to race ahead while first is blocked
        tokio::time::sleep(std::time::Duration::from_millis(40)).await;
        assert!(
            writes.lock().unwrap().is_empty(),
            "second native copy must wait for first native copy to finish: {:?}",
            *writes.lock().unwrap()
        );
        // Osc52 must remain lock-free while native copy is blocked
        assert!(app.services.clipboard.copy_osc52_only("osc52"));

        release_tx.send(()).unwrap();
        for h in state.clipboard_tasks {
            let _ = h.await;
        }
        assert_eq!(*writes.lock().unwrap(), vec!["first".to_string(), "second".to_string()]);
    }

    #[test]
    fn optimistic_thread_meta_kind_after_thread_created_syncs_group_focus() {
        use crate::app::{FocusedPane, ThreadItem, ThreadStore};
        use crate::engine_port::HydratedThread;

        let mut app = App {
            thread_store: ThreadStore {
                active_thread_id: "r1".to_string(),
                threads: vec![ThreadItem {
                    id: "r1".to_string(),
                    title: "Root".to_string(),
                    custom_name: None,
                    anchors: Vec::new(),
                }],
                ..Default::default()
            },
            ..Default::default()
        };
        let (_tx, mut rx) = mpsc::unbounded_channel();
        let mut state = RunnerDispatchState::default();

        // Streamed ThreadCreated arrives before OptimisticThreadMeta, setting Composer focus
        process_runner_local_event(
            &mut app,
            RunnerLocalEvent::Engine(TuiEngineEvent::ThreadCreated {
                thread: HydratedThread {
                    id: "g1".to_string(),
                    title: "Group".to_string(),
                    ..HydratedThread::default()
                },
            }),
            &mut rx,
            &mut state,
        );
        // Even if a pre-populated default metadata entry (Agent) existed, OptimisticThreadMeta(Group) must correct it
        app.thread_store.thread_meta.insert(
            "g1".to_string(),
            ThreadMeta {
                thread_id: "g1".to_string(),
                kind: grein_core::ThreadKind::Agent,
                ..ThreadMeta::default()
            },
        );
        app.set_focus(FocusedPane::Composer);

        process_runner_local_event(
            &mut app,
            RunnerLocalEvent::OptimisticThreadMeta(ThreadMeta {
                thread_id: "g1".to_string(),
                kind: grein_core::ThreadKind::Group,
                parent_thread_id: Some("r1".to_string()),
                ..ThreadMeta::default()
            }),
            &mut rx,
            &mut state,
        );

        assert_eq!(
            app.thread_store.thread_meta.get("g1").map(|m| m.kind),
            Some(grein_core::ThreadKind::Group)
        );
        assert_eq!(app.interaction.focused_pane, FocusedPane::Tree);
    }

    #[test]
    fn delayed_streamed_thread_merged_after_merge_fallback_does_not_duplicate_landmark() {
        use crate::app::{ThreadItem, ThreadStore};

        let mut app = App {
            thread_store: ThreadStore {
                active_thread_id: "r1".to_string(),
                threads: vec![
                    ThreadItem {
                        id: "r1".to_string(),
                        title: "Root".to_string(),
                        custom_name: None,
                        anchors: Vec::new(),
                    },
                    ThreadItem {
                        id: "b1".to_string(),
                        title: "Branch".to_string(),
                        custom_name: None,
                        anchors: Vec::new(),
                    },
                ],
                ..Default::default()
            },
            ..Default::default()
        };
        let (_tx, mut rx) = mpsc::unbounded_channel();
        let mut state = RunnerDispatchState::default();
        state.pending_local_merges.insert("b1".to_string(), 1);

        // Fallback runs first when streamed event hasn't arrived yet
        process_runner_local_event(
            &mut app,
            RunnerLocalEvent::MergeFallback {
                thread_id: "b1".to_string(),
                target_thread_id: "r1".to_string(),
                summary: Some("done".to_string()),
            },
            &mut rx,
            &mut state,
        );

        // Delayed streamed ThreadMerged arrives afterwards -> must NOT append duplicate landmark
        process_streamed_engine_event(
            &mut app,
            TuiEngineEvent::ThreadMerged {
                thread_id: "b1".to_string(),
                target_thread_id: "r1".to_string(),
                summary: "done".to_string(),
                source_title: None,
                git_branch: None,
                diff_stats: None,
            },
            &mut state,
        );

        let root_md = app
            .thread_store
            .thread_transcripts
            .get("r1")
            .map(String::as_str)
            .unwrap_or("");
        assert_eq!(
            root_md.matches("done").count(),
            1,
            "duplicate join landmark appended into root transcript:\n{root_md}"
        );
    }
}
