use std::path::PathBuf;

use super::super::modal_host::{PendingActionConfirm, PendingActionKind};
use super::super::types::{App, AppAction, PendingThreadDelete, TuiExitReason};
use super::parse_term_cwd;

fn expand_tilde_path(raw: &str) -> String {
    if raw == "~" || raw.starts_with("~/") {
        if let Some(home) = std::env::var_os("HOME").filter(|h| !h.is_empty()) {
            let home_path = PathBuf::from(home);
            let joined = if raw == "~" {
                home_path
            } else {
                home_path.join(raw.trim_start_matches("~/"))
            };
            return joined.to_string_lossy().into_owned();
        }
    }
    raw.to_string()
}

fn is_path_like_arg(arg: &str) -> bool {
    arg == "~"
        || arg == "."
        || arg == ".."
        || arg.starts_with("~/")
        || arg.starts_with('/')
        || arg.starts_with("./")
        || arg.starts_with("../")
}

fn split_first_arg(input: &str) -> Option<(String, &str)> {
    let trimmed = input.trim_start();
    if trimmed.is_empty() {
        return None;
    }
    let first_ch = trimmed.chars().next()?;
    if first_ch == '"' || first_ch == '\'' {
        let rest_after_open = &trimmed[first_ch.len_utf8()..];
        if let Some(end_idx) = rest_after_open.find(first_ch) {
            let token = rest_after_open[..end_idx].to_string();
            let remainder = rest_after_open[end_idx + first_ch.len_utf8()..].trim();
            return Some((token, remainder));
        }
    }
    let mut parts = trimmed.splitn(2, char::is_whitespace);
    let token = parts.next()?.to_string();
    let remainder = parts.next().unwrap_or("").trim();
    Some((token, remainder))
}

struct ParsedNewRootArgs {
    title: Option<String>,
    cwd: Option<String>,
    profile_id: Option<String>,
}

fn parse_new_root_args(rest: &str) -> Result<ParsedNewRootArgs, &'static str> {
    let mut rem = rest.trim();
    if rem.is_empty() {
        return Ok(ParsedNewRootArgs {
            title: None,
            cwd: None,
            profile_id: None,
        });
    }
    let mut profile_id: Option<String> = None;
    let mut cwd: Option<String> = None;

    while let Some((first, after_first)) = split_first_arg(rem) {
        if first == "--profile" || first == "-p" {
            let Some((prof_raw, after_prof)) = split_first_arg(after_first) else {
                return Err("Usage: /:new [--profile <name>] [--cwd <path>] [title]");
            };
            let clean = prof_raw.trim().to_ascii_lowercase();
            if clean.is_empty() || clean.starts_with('-') {
                return Err("Usage: /:new [--profile <name>] [--cwd <path>] [title]");
            }
            profile_id = Some(clean);
            rem = after_prof;
            continue;
        }
        if let Some(eq_prof) = first.strip_prefix("--profile=") {
            let clean = eq_prof.trim().to_ascii_lowercase();
            if clean.is_empty() {
                return Err("Usage: /:new [--profile <name>] [--cwd <path>] [title]");
            }
            profile_id = Some(clean);
            rem = after_first;
            continue;
        }
        if first == "--cwd" {
            let Some((path_raw, after_path)) = split_first_arg(after_first) else {
                return Err("Usage: /:new [--profile <name>] [--cwd <path>] [title]");
            };
            if path_raw.trim().is_empty() {
                return Err("Usage: /:new [--profile <name>] [--cwd <path>] [title]");
            }
            cwd = Some(expand_tilde_path(path_raw.trim()));
            rem = after_path;
            continue;
        }
        if let Some(eq_cwd) = first.strip_prefix("--cwd=") {
            if eq_cwd.trim().is_empty() {
                return Err("Usage: /:new [--profile <name>] [--cwd <path>] [title]");
            }
            cwd = Some(expand_tilde_path(eq_cwd.trim()));
            rem = after_first;
            continue;
        }
        if cwd.is_none() && is_path_like_arg(&first) {
            cwd = Some(expand_tilde_path(&first));
            rem = after_first;
        }
        break;
    }

    let title = (!rem.trim().is_empty()).then(|| rem.trim().to_string());
    Ok(ParsedNewRootArgs {
        title,
        cwd,
        profile_id,
    })
}

impl App {
    pub(super) fn execute_reload_command(&mut self, rest: &str) {
        let arg = rest.trim();
        let reason = match arg {
            "" => TuiExitReason::Reload,
            "--server" => TuiExitReason::ReloadServer,
            _ => {
                self.set_error_notice("Usage: /:reload [--server]");
                return;
            }
        };
        if !self.attached_to_daemon {
            self.set_error_notice(
                "Reload requires the background server (sandbox agents/shells would terminate)",
            );
            return;
        }
        if reason == TuiExitReason::ReloadServer {
            if let Some(ref host) = self.remote_host {
                self.set_error_notice(format!(
                    "Cannot restart remote daemon from client; run 'grein daemon restart' on {host}"
                ));
                return;
            }
        }
        self.exit_reason = reason;
        self.should_quit = true;
    }

    pub(super) fn execute_new_root_command(&mut self, rest: &str) {
        match parse_new_root_args(rest) {
            Ok(ParsedNewRootArgs {
                title,
                cwd,
                profile_id: Some(profile),
            }) => match self.validate_profile_arg(&profile) {
                Ok(valid_profile) => {
                    self.clear_status_notice();
                    self.pending_actions
                        .push_back(AppAction::CreateRootWithProfile {
                            title,
                            cwd,
                            profile_id: Some(valid_profile),
                        });
                }
                Err(msg) => {
                    self.set_error_notice(msg);
                }
            },
            Ok(ParsedNewRootArgs {
                title,
                cwd,
                profile_id: None,
            }) => {
                self.clear_status_notice();
                self.pending_actions
                    .push_back(AppAction::CreateRoot { title, cwd });
            }
            Err(usage) => {
                self.set_error_notice(usage);
            }
        }
    }
    pub(crate) fn confirm_delete_thread(&mut self, thread_id: impl Into<String>) {
        let tid = thread_id.into();
        if !self.can_delete_thread(&tid) {
            self.set_error_notice("Cannot delete the only context");
            return;
        }
        let title = self.display_title_for(&tid, &tid);
        self.modals.set_thread_delete(PendingThreadDelete {
            thread_id: tid,
            title,
        });
    }

    pub(super) fn execute_clear_command(&mut self, from_palette: bool) {
        if from_palette && self.guard_virtual_subagent_mutation() {
            return;
        }
        let target_id = if from_palette {
            self.selected_or_active_thread_id()
        } else {
            self.thread_store.active_thread_id.clone()
        };
        if self.is_group_thread(&target_id) {
            self.set_error_notice("Group folders do not have a session to clear");
            return;
        }
        if self.is_terminal_thread(&target_id) {
            self.set_error_notice("Shell terminals do not support /:clear");
            return;
        }

        let transcript = if target_id == self.thread_store.active_thread_id {
            &self.thread_store.active_transcript_md
        } else {
            self.thread_store
                .thread_transcripts
                .get(&target_id)
                .map(String::as_str)
                .unwrap_or("")
        };
        let turn_count = crate::transcript::collect_turns(transcript).len();
        let blocks_count = self
            .thread_store
            .thread_blocks
            .get(&target_id)
            .map_or(0, |b| b.blocks.len());
        let has_content = !transcript.trim().is_empty() || turn_count > 0 || blocks_count > 0;
        if has_content {
            let label = self.display_title_for(&target_id, &target_id);
            let impact = if turn_count > 0 {
                format!("Clear {turn_count} turn(s) and reset session for \"{label}\"?")
            } else {
                format!("Clear active transcript ({blocks_count} block(s)) and reset session for \"{label}\"?")
            };
            self.modals.set_action_confirm(PendingActionConfirm {
                kind: PendingActionKind::ClearSession {
                    thread_id: target_id,
                    turn_count,
                },
                title: " Clear Session ".to_string(),
                summary: impact,
                confirm_label: "Clear".to_string(),
            });
            return;
        }

        self.perform_clear_session(target_id);
    }

    pub(crate) fn perform_clear_session(&mut self, target_id: String) {
        if target_id == self.thread_store.active_thread_id {
            self.clear_pane_selection();
            self.thread_store.active_transcript_md.clear();
            self.composer.pending_attachments.clear();
        }
        self.thread_store
            .thread_pending_attachments
            .remove(&target_id);
        self.thread_store.thread_transcripts.remove(&target_id);
        self.thread_store.thread_blocks.remove(&target_id);
        self.thread_store.thread_blocks_synced_md.remove(&target_id);
        self.thread_store.thread_plans.remove(&target_id);
        self.thread_store.thread_plan_collapsed.remove(&target_id);
        self.thread_store.thread_context_usage.remove(&target_id);
        self.thread_store.thread_billed_tokens.remove(&target_id);
        self.thread_store.thread_thoughts.remove(&target_id);
        self.thread_store.thread_active_tool.remove(&target_id);
        self.thread_store.thread_active_tools.remove(&target_id);
        self.thread_store
            .streaming_assistant_threads
            .remove(&target_id);
        self.thread_store.thread_turn_started_ms.remove(&target_id);
        self.thread_store
            .thread_last_acp_activity_ms
            .remove(&target_id);
        self.thread_store.thread_queued_turns.remove(&target_id);
        let _ = self.ui_prefs.stream_reveal.flush_thread(&target_id);
        self.composer
            .pending_edit_originals
            .retain(|(tid, _), _| tid != &target_id);
        if self
            .composer
            .editing_queued
            .as_ref()
            .is_some_and(|e| e.thread_id == target_id)
        {
            self.composer.editing_queued = None;
            self.restore_stashed_thread_draft(&target_id);
        }
        self.thread_store.thread_queue_paused.remove(&target_id);
        self.thread_store.cancelling_threads.remove(&target_id);
        self.clear_thread_subagents_state(&target_id);
        if self
            .interaction
            .trace_inspector
            .as_ref()
            .is_some_and(|t| t.thread_id == target_id)
        {
            self.reset_trace_inspector_state();
        }
        self.render_cache.remove_thread(&target_id);
        self.clear_unread_badge(&target_id);
        self.dopamine.turn_metrics.clear_thread(&target_id);
        self.thread_store.thread_agent_meta.remove(&target_id);
        self.thread_store.thread_config_options.remove(&target_id);
        self.thread_store.thread_commands.remove(&target_id);
        self.thread_store
            .thread_statuses
            .insert(target_id.clone(), "idle".to_string());
        self.transcript_viewport_mut(&target_id).scroll_to_bottom();

        if target_id == self.thread_store.active_thread_id {
            self.sync_anchors();
        } else {
            if let Some(thread) = self
                .thread_store
                .threads
                .iter_mut()
                .find(|t| t.id == target_id)
            {
                thread.anchors.clear();
            }
            crate::app::tree_order::rebuild_tree_nodes(self);
        }

        self.set_positive_toast("Cleared session & transcript");
        self.bump_paste_context_generation();
        self.pending_actions
            .push_back(AppAction::ResetThreadSession {
                thread_id: target_id,
            });
    }

    pub(super) fn execute_cd_command(&mut self, rest: &str, from_palette: bool) {
        let target_id = if from_palette {
            self.selected_or_active_thread_id()
        } else {
            self.thread_store.active_thread_id.clone()
        };
        if self.is_group_thread(&target_id) {
            self.set_error_notice("Group folders do not have a working directory");
            return;
        }
        let Some(raw_path) = parse_term_cwd(rest) else {
            if let Some(cur) = self
                .thread_store
                .thread_meta
                .get(&target_id)
                .and_then(|m| m.cwd.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                self.set_typed_notice(
                    super::super::render_cache::StatusNoticeKind::Info,
                    format!("Current directory: {cur} (usage: /:cd <path>)"),
                    None,
                );
            } else {
                self.set_typed_notice(
                    super::super::render_cache::StatusNoticeKind::Info,
                    "Usage: /:cd <path> (e.g. /:cd ~/projects)",
                    None,
                );
            }
            return;
        };

        let path = expand_tilde_path(&raw_path);
        self.set_typed_notice(
            super::super::render_cache::StatusNoticeKind::Info,
            format!("Changing directory to {path}..."),
            None,
        );
        self.pending_actions.push_back(AppAction::SetThreadCwd {
            thread_id: target_id,
            path,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::super::super::types::{TuiExitReason, TuiServices};
    use super::*;

    #[test]
    fn reload_command_respects_attached_to_daemon_and_server_flag() {
        let mut standalone = App::new();
        assert!(!standalone.attached_to_daemon);
        assert!(standalone.execute_slash_command("/reload", false));
        assert!(!standalone.should_quit());
        assert_eq!(standalone.exit_reason, TuiExitReason::Quit);
        assert_eq!(
            standalone.interaction.status_notice.as_deref(),
            Some("Reload requires the background server (sandbox agents/shells would terminate)")
        );

        let services = TuiServices::default().with_attached_to_daemon(true);
        let mut attached = App::with_services(services);
        assert!(attached.attached_to_daemon);
        assert!(attached.execute_slash_command("/reload", false));
        assert!(attached.should_quit());
        assert_eq!(attached.exit_reason, TuiExitReason::Reload);

        let mut attached_server =
            App::with_services(TuiServices::default().with_attached_to_daemon(true));
        attached_server.execute_sidebar_command(":reload --server");
        assert!(attached_server.should_quit());
        assert_eq!(attached_server.exit_reason, TuiExitReason::ReloadServer);
    }

    #[test]
    fn reload_server_is_blocked_for_remote_host_while_client_reload_works() {
        let remote_services = TuiServices::default()
            .with_attached_to_daemon(true)
            .with_remote_host(Some(" devbox ".into()));
        assert_eq!(remote_services.remote_host.as_deref(), Some("devbox"));

        let mut remote_server_reload = App::with_services(remote_services.clone());
        assert_eq!(remote_server_reload.remote_host.as_deref(), Some("devbox"));
        remote_server_reload.execute_sidebar_command(":reload --server");
        assert!(!remote_server_reload.should_quit());
        assert_eq!(remote_server_reload.exit_reason, TuiExitReason::Quit);
        assert_eq!(
            remote_server_reload.interaction.status_notice.as_deref(),
            Some("Cannot restart remote daemon from client; run 'grein daemon restart' on devbox")
        );

        let mut remote_client_reload = App::with_services(remote_services);
        assert!(remote_client_reload.execute_slash_command("/reload", false));
        assert!(remote_client_reload.should_quit());
        assert_eq!(remote_client_reload.exit_reason, TuiExitReason::Reload);
    }

    #[test]
    fn new_root_command_parses_cwd_flag_and_bare_paths() {
        let mut app = App::new();
        assert!(app.execute_slash_command("/new ~/foo", false));
        let expected_home = std::env::var_os("HOME")
            .filter(|h| !h.is_empty())
            .map(|h| PathBuf::from(h).join("foo").to_string_lossy().into_owned())
            .unwrap_or_else(|| "~/foo".to_string());
        assert_eq!(
            app.pending_actions.pop_front(),
            Some(AppAction::CreateRoot {
                title: None,
                cwd: Some(expected_home),
            })
        );

        app.execute_sidebar_command(":new --cwd /tmp/repo My Title");
        assert_eq!(
            app.pending_actions.pop_front(),
            Some(AppAction::CreateRoot {
                title: Some("My Title".to_string()),
                cwd: Some("/tmp/repo".to_string()),
            })
        );

        app.execute_slash_command("/new ..", false);
        assert_eq!(
            app.pending_actions.pop_front(),
            Some(AppAction::CreateRoot {
                title: None,
                cwd: Some("..".to_string()),
            })
        );

        app.execute_slash_command("/new Feature Brainstorm", false);
        assert_eq!(
            app.pending_actions.pop_front(),
            Some(AppAction::CreateRoot {
                title: Some("Feature Brainstorm".to_string()),
                cwd: None,
            })
        );

        app.set_profiles(vec![crate::engine_port::ProfileSummary {
            name: "default".to_string(),
            is_default: true,
            ..Default::default()
        }]);
        app.execute_slash_command("/new --profile bogus", false);
        assert!(app.pending_actions.is_empty());
        assert_eq!(
            app.interaction.status_notice.as_deref(),
            Some("Unknown profile 'bogus'")
        );
    }
}
