use std::path::Path;

use grein_acp::{AcpConfigOption as AcpRawConfigOption, AcpSlashCommand, AcpUsage, ToolInvocationRequest};
use grein_core::model::ThreadId;
use grein_core::port::dto::{AgentConfigOption, AgentSlashCommand, EngineStreamEvent};

use super::super::types::{
    acp_config_option_to_core, extract_model_mode_effort_from_options, is_mode_option,
    is_model_option, merge_updated_config_options,
};
use super::listener::ListenerContext;
use super::EngineRuntime;

impl ListenerContext {
    pub(super) fn apply_config_options_update(&self, config_options: Vec<AcpRawConfigOption>) {
        let incoming: Vec<AgentConfigOption> = config_options
            .iter()
            .map(acp_config_option_to_core)
            .collect();
        let mut emit_opts = None;
        let mut emit_meta = None;
        if let Ok(mut state) = self.runtime.lock() {
            if let Some(entry) = state.active_acp_sessions.get_mut(&self.thread_id) {
                if entry.session_id == self.session_id {
                    let (merged, next_legacy_model, next_legacy_mode) =
                        merge_updated_config_options(
                            &entry.config_options,
                            incoming,
                            entry.has_legacy_model,
                            entry.has_legacy_mode,
                        );
                    entry.has_legacy_model = next_legacy_model;
                    entry.has_legacy_mode = next_legacy_mode;
                    let (new_model, new_mode, new_effort) = extract_model_mode_effort_from_options(
                        &merged,
                        entry.model.clone(),
                        entry.mode.clone(),
                        entry.effort.clone(),
                    );
                    let meta_changed = new_model != entry.model
                        || new_mode != entry.mode
                        || new_effort != entry.effort;
                    entry.config_options = merged.clone();
                    entry.model = new_model.clone();
                    entry.mode = new_mode.clone();
                    entry.effort = new_effort.clone();
                    emit_opts = Some(merged);
                    if meta_changed
                        || new_model.is_some()
                        || new_mode.is_some()
                        || new_effort.is_some()
                    {
                        emit_meta = Some((new_model, new_mode, new_effort));
                    }
                }
            }
        }
        if let Some(config_options) = emit_opts {
            self.runtime.emit_tui(EngineStreamEvent::AgentConfigUpdated {
                thread_id: self.thread_id.clone(),
                config_options,
            });
        }
        if let Some((model, mode, effort)) = emit_meta {
            self.runtime.emit_tui(EngineStreamEvent::AgentMetaUpdated {
                thread_id: self.thread_id.clone(),
                model,
                mode,
                effort,
            });
        }
    }

    pub(super) async fn apply_available_commands_update(&self, commands: Vec<AcpSlashCommand>) {
        let acp_cmds: Vec<AgentSlashCommand> = commands
            .into_iter()
            .map(|c| AgentSlashCommand {
                name: c.name,
                description: c.description,
                arg_hint: c.arg_hint,
            })
            .collect();
        let provider_hint = self.runtime.lock().ok().and_then(|state| {
            state
                .active_acp_sessions
                .get(&self.thread_id)
                .filter(|e| e.session_id == self.session_id)
                .map(|e| e.provider_id.clone())
                .filter(|id| !id.eq_ignore_ascii_case("default"))
        });
        let workspace_cwd = self
            .runtime
            .storage
            .get_thread(&self.tid)
            .ok()
            .flatten()
            .map(|t| self.runtime.resolve_thread_cwd(&t))
            .or_else(|| Some(self.runtime.cwd.clone()));
        let discovered = self
            .runtime
            .discover_local_commands(provider_hint, workspace_cwd)
            .await;
        let merged = crate::skills_discovery::merge_available_commands(acp_cmds, discovered);
        let mut updated = false;
        let mut notify = None;
        if let Ok(mut state) = self.runtime.lock() {
            if let Some(entry) = state.active_acp_sessions.get_mut(&self.thread_id) {
                if entry.session_id == self.session_id {
                    entry.available_commands = merged.clone();
                    entry.commands_settled = true;
                    notify = Some(std::sync::Arc::clone(&entry.commands_notify));
                    updated = true;
                }
            }
        }
        if let Some(notify) = notify {
            notify.notify_waiters();
        }
        if updated {
            self.runtime
                .emit_tui(EngineStreamEvent::AgentCommandsUpdated {
                    thread_id: self.thread_id.clone(),
                    commands: merged,
                });
        }
    }

    pub(super) fn apply_single_meta_update(
        &self,
        new_value: &str,
        matches_opt: fn(&AgentConfigOption) -> bool,
        is_mode: bool,
    ) {
        if new_value.trim().is_empty() {
            return;
        }
        let mut updated_meta = None;
        let mut updated_opts = None;
        if let Ok(mut state) = self.runtime.lock() {
            if let Some(entry) = state.active_acp_sessions.get_mut(&self.thread_id) {
                if entry.session_id == self.session_id {
                    let mut changed_opt = false;
                    for opt in &mut entry.config_options {
                        if matches_opt(opt) && opt.current_value != new_value {
                            opt.current_value = new_value.to_string();
                            changed_opt = true;
                        }
                    }
                    let (model_arg, mode_arg) = if is_mode {
                        (entry.model.clone(), Some(new_value.to_string()))
                    } else {
                        (Some(new_value.to_string()), entry.mode.clone())
                    };
                    let (model, mode, effort) = extract_model_mode_effort_from_options(
                        &entry.config_options,
                        model_arg,
                        mode_arg,
                        entry.effort.clone(),
                    );
                    entry.model = model.clone();
                    entry.mode = mode.clone();
                    entry.effort = effort.clone();
                    updated_meta = Some((model, mode, effort));
                    if changed_opt {
                        updated_opts = Some(entry.config_options.clone());
                    }
                }
            }
        }
        if let Some((model, mode, effort)) = updated_meta {
            self.runtime.emit_tui(EngineStreamEvent::AgentMetaUpdated {
                thread_id: self.thread_id.clone(),
                model,
                mode,
                effort,
            });
        }
        if let Some(config_options) = updated_opts {
            self.runtime.emit_tui(EngineStreamEvent::AgentConfigUpdated {
                thread_id: self.thread_id.clone(),
                config_options,
            });
        }
    }

    pub(super) fn apply_mode_update(&self, current_mode_id: &str) {
        self.apply_single_meta_update(current_mode_id, is_mode_option, true);
    }

    pub(super) fn apply_model_update(&self, model_id: &str) {
        self.apply_single_meta_update(model_id, is_model_option, false);
    }
}

pub(super) fn is_thread_in_isolated_worktree(runtime: &EngineRuntime, tid: ThreadId) -> bool {
    let Ok(Some(thread)) = runtime.storage.get_thread(&tid) else {
        return false;
    };
    let Some(raw) = thread.cwd.as_deref().map(str::trim).filter(|s| !s.is_empty()) else {
        return false;
    };
    let path = Path::new(raw);
    if let Some(status) = runtime.git_inspector.inspect_git_status(path) {
        if status.is_worktree {
            return true;
        }
    }
    super::pty_notifier::is_isolated_worktree_path_with_bases(
        path,
        &runtime.effective_worktrees_base(),
        &runtime.effective_shadow_base(),
    )
}

fn normalize_acp_mode(mode: &str) -> String {
    mode.trim().to_ascii_lowercase().replace(['-', '_'], "")
}

pub(super) fn should_auto_allow_for_acp_mode(
    mode: Option<&str>,
    request: &ToolInvocationRequest,
) -> bool {
    let Some(raw) = mode else {
        return false;
    };
    match normalize_acp_mode(raw).as_str() {
        "auto" | "bypasspermissions" | "dontask" | "yolo" => true,
        "acceptedits" => request.is_write_or_edit_tool(),
        _ => false,
    }
}

pub(super) fn extract_billed_tokens(usage: Option<AcpUsage>) -> Option<u64> {
    let u = usage?;
    let total = if u.total_tokens > 0 {
        u.total_tokens
    } else {
        u.input_tokens
            .saturating_add(u.output_tokens)
            .saturating_add(u.cached_read_tokens)
            .saturating_add(u.cached_write_tokens)
            .saturating_add(u.thought_tokens)
    };
    (total > 0).then_some(total)
}
