use crate::engine_port::SideQuestionContextMode;
use crate::theme::SettingsModalTab;

#[path = "slash_extra.rs"]
mod slash_extra;

use super::pickers::{find_config_option, match_config_choice};
use super::render_cache::StatusNoticeKind;
use super::transcript_ops::CopyMode;
use super::types::{App, AppAction};

fn parse_checkpoint_args(rest: &str) -> (bool, Option<String>) {
    let trimmed = rest.trim();
    if trimmed == "--open" {
        return (true, None);
    }
    if let Some(after) = trimmed.strip_prefix("--open") {
        if after.starts_with(char::is_whitespace) {
            let lbl = after.trim();
            return (true, (!lbl.is_empty()).then(|| lbl.to_string()));
        }
    }
    if let Some(before) = trimmed.strip_suffix("--open") {
        if before.ends_with(char::is_whitespace) {
            let lbl = before.trim();
            return (true, (!lbl.is_empty()).then(|| lbl.to_string()));
        }
    }
    (false, (!trimmed.is_empty()).then(|| trimmed.to_string()))
}

pub(crate) fn parse_config_arg(rest: &str) -> (bool, String) {
    let trimmed = rest.trim();
    if trimmed.is_empty() {
        return (false, String::new());
    }
    if let Some(after) = trimmed.strip_prefix("--default") {
        if after.is_empty() || after.starts_with(char::is_whitespace) {
            return (true, after.trim().to_string());
        }
    }
    if let Some(before) = trimmed.strip_suffix("--default") {
        if before.ends_with(char::is_whitespace) {
            return (true, before.trim().to_string());
        }
    }
    let mut split = trimmed.splitn(2, char::is_whitespace);
    if let (Some(first), Some(second)) = (split.next(), split.next()) {
        if first.eq_ignore_ascii_case("default") && !second.trim().is_empty() {
            return (true, second.trim().to_string());
        }
    }
    (false, trimmed.to_string())
}

pub(crate) fn parse_term_cwd(rest: &str) -> Option<String> {
    let trimmed = rest.trim();
    if trimmed.is_empty() {
        return None;
    }
    let unquoted = if trimmed.len() >= 2
        && ((trimmed.starts_with('"') && trimmed.ends_with('"'))
            || (trimmed.starts_with('\'') && trimmed.ends_with('\'')))
    {
        trimmed[1..trimmed.len() - 1].trim()
    } else {
        trimmed
    };
    (!unquoted.is_empty()).then(|| unquoted.to_string())
}

pub(crate) fn parse_term_args(rest: &str) -> (bool, Option<String>) {
    let trimmed = rest.trim();
    if trimmed == "--root" {
        return (true, None);
    }
    if let Some(after) = trimmed.strip_prefix("--root") {
        if after.starts_with(char::is_whitespace) {
            return (true, parse_term_cwd(after));
        }
    }
    if let Some(before) = trimmed.strip_suffix("--root") {
        if before.ends_with(char::is_whitespace) {
            return (true, parse_term_cwd(before));
        }
    }
    (false, parse_term_cwd(trimmed))
}

impl App {
    pub fn execute_slash_command(&mut self, trimmed: &str, from_palette: bool) -> bool {
        let mut parts = trimmed.splitn(2, char::is_whitespace);
        let head = parts.next().unwrap_or("");
        let head_lower = head.to_ascii_lowercase();
        let rest = parts.next().unwrap_or("").trim();

        match head_lower.as_str() {
            "/?" | "/help" => {
                self.open_help_modal();
                true
            }
            "/zoom" => {
                self.toggle_sidebar_zoom();
                true
            }
            "/switch" | "/go" | "/jump" => {
                self.open_quick_switcher_with_query(rest);
                true
            }
            "/trace" | "/waterfall" => {
                self.reset_stage_overlays();
                self.execute_trace_command(rest, from_palette);
                true
            }
            "/tower" | "/dashboard" | "/fleet" => {
                self.execute_tower_command(rest, from_palette);
                true
            }
            "/race" => {
                self.execute_race_command(rest, from_palette);
                true
            }
            "/snapshots" | "/snapshot" | "/snaps" | "/timeline" | "/rewind" => {
                self.execute_snapshots_command(rest, from_palette);
                true
            }
            "/checkpoint" => {
                self.execute_checkpoint_command(rest, from_palette);
                true
            }
            "/pin" => {
                self.execute_pin_command(rest, from_palette);
                true
            }
            "/unpin" => {
                self.execute_unpin_command(rest, from_palette);
                true
            }
            "/unpin-all" | "/unpinall" => {
                self.execute_unpin_all_command();
                true
            }
            "/resize" | "/resizesplit" => {
                self.execute_resize_command(rest);
                true
            }
            "/copy" => {
                match rest.to_ascii_lowercase().as_str() {
                    "" => self.copy_transcript_content(CopyMode::LastReply),
                    "code" => self.copy_transcript_content(CopyMode::CodeBlock),
                    "all" => self.copy_transcript_content(CopyMode::All),
                    _ => {
                        self.interaction.status_notice =
                            Some("Usage: /copy [code|all]".to_string());
                    }
                }
                true
            }
            "/commands" => {
                let active_id = self.thread_store.active_thread_id.clone();
                if let Some(cmds) = self.thread_store.thread_commands.get(&active_id).cloned() {
                    if !cmds.is_empty() {
                        self.record_agent_commands_note(&active_id, &cmds);
                        return true;
                    }
                }
                self.interaction.status_notice = Some("Fetching agent commands...".to_string());
                self.pending_actions
                    .push_back(AppAction::FetchAgentCommands {
                        thread_id: active_id,
                    });
                true
            }
            "/model" | "/mode" | "/thinking" | "/effort" => {
                let target_config_id = match head_lower.as_str() {
                    "/model" => "model",
                    "/mode" => "mode",
                    _ => "thought_level",
                };
                let (set_default, query) = parse_config_arg(rest);
                let active_id = self.thread_store.active_thread_id.clone();
                if query.is_empty() {
                    self.pending_actions.push_back(AppAction::OpenConfigPicker {
                        thread_id: active_id,
                        config_id: target_config_id.to_string(),
                    });
                    return true;
                }
                if let Some(opt) = self
                    .thread_store
                    .thread_config_options
                    .get(&active_id)
                    .and_then(|opts| find_config_option(opts, target_config_id))
                    .cloned()
                {
                    if opt.options.is_empty() {
                        self.pending_actions.push_back(AppAction::SetAgentConfig {
                            thread_id: active_id,
                            config_id: opt.id,
                            value: query,
                            set_default,
                        });
                    } else if let Some(choice) = match_config_choice(&opt.options, &query) {
                        self.pending_actions.push_back(AppAction::SetAgentConfig {
                            thread_id: active_id,
                            config_id: opt.id,
                            value: choice.value.clone(),
                            set_default,
                        });
                    } else {
                        self.interaction.status_notice =
                            Some(format!("No {} option matching '{query}'", opt.name));
                    }
                } else {
                    self.pending_actions
                        .push_back(AppAction::ApplyAgentConfigQuery {
                            thread_id: active_id,
                            config_id: target_config_id.to_string(),
                            query,
                            set_default,
                        });
                }
                true
            }
            "/delete" | "/close" => {
                let target_id = if rest.is_empty() {
                    if from_palette {
                        if self.guard_virtual_subagent_mutation() {
                            return true;
                        }
                        Some(self.selected_or_active_thread_id())
                    } else {
                        Some(self.thread_store.active_thread_id.clone())
                    }
                } else {
                    self.thread_store
                        .threads
                        .iter()
                        .find(|t| t.id == rest || t.title == rest)
                        .map(|t| t.id.clone())
                };
                if let Some(id) = target_id {
                    self.confirm_delete_thread(id);
                } else {
                    self.interaction.status_notice = Some(format!("Unknown context: {rest}"));
                }
                true
            }
            "/branch" | "/fork" | "/grein" => {
                let title = (!rest.is_empty()).then(|| rest.to_string());
                let source_thread_id = if from_palette {
                    if self.guard_virtual_subagent_mutation() {
                        return true;
                    }
                    self.selected_or_active_thread_id()
                } else {
                    self.thread_store.active_thread_id.clone()
                };
                self.interaction.status_notice = None;
                if self.is_group_thread(&source_thread_id) {
                    self.pending_actions
                        .push_back(AppAction::CreateAgentThread {
                            title,
                            cwd: None,
                            parent_thread_id: Some(source_thread_id),
                            agent_provider: None,
                        });
                } else {
                    self.pending_actions.push_back(AppAction::ForkBranch {
                        source_thread_id,
                        title,
                    });
                }
                true
            }
            "/root" | "/new" => {
                self.execute_new_root_command(rest);
                true
            }
            "/group" | "/folder" => {
                let title = (!rest.is_empty()).then(|| rest.to_string());
                let target_id = if from_palette {
                    self.selected_or_active_thread_id()
                } else {
                    self.thread_store.active_thread_id.clone()
                };
                let parent_thread_id = self.is_group_thread(&target_id).then_some(target_id);
                self.interaction.status_notice = None;
                self.pending_actions.push_back(AppAction::CreateGroup {
                    title,
                    parent_thread_id,
                });
                true
            }
            "/rename" => {
                if rest.is_empty() {
                    if from_palette {
                        self.begin_inline_rename();
                    } else {
                        self.interaction.status_notice =
                            Some("Usage: /rename <new title>".to_string());
                    }
                } else {
                    let thread_id = if from_palette {
                        if self.guard_virtual_subagent_mutation() {
                            return true;
                        }
                        self.selected_or_active_thread_id()
                    } else {
                        self.thread_store.active_thread_id.clone()
                    };
                    self.interaction.status_notice = None;
                    self.pending_actions.push_back(AppAction::RenameThread {
                        thread_id,
                        title: rest.to_string(),
                    });
                    self.sync_focus_for_active_thread();
                }
                true
            }
            "/join" | "/merge" => {
                let source_thread_id = if from_palette {
                    if self.guard_virtual_subagent_mutation() {
                        return true;
                    }
                    self.selected_or_active_thread_id()
                } else {
                    self.thread_store.active_thread_id.clone()
                };
                let summary = (!rest.is_empty()).then(|| rest.to_string());
                self.request_join_thread(source_thread_id, summary);
                true
            }
            "/term" | "/terminal" | "/zsh" | "/sh" | "/shell" | "/bash" => {
                let (is_root, cwd) = parse_term_args(rest);
                let parent_id = if is_root {
                    None
                } else if from_palette {
                    Some(self.selected_or_active_thread_id())
                } else {
                    Some(self.thread_store.active_thread_id.clone())
                };
                self.dispatch_create_terminal(parent_id, cwd);
                true
            }
            "/usage" | "/context" => {
                self.execute_usage_command(from_palette);
                true
            }
            "/worktrees" => {
                let filter = (!rest.is_empty()).then(|| rest.to_string());
                self.open_worktrees_sidebar_view(filter);
                true
            }
            "/worktree" | "/wt" => {
                let target_thread = if from_palette {
                    self.selected_or_active_thread_id()
                } else {
                    self.thread_store.active_thread_id.clone()
                };
                if self.is_group_thread(&target_thread) {
                    self.interaction.status_notice =
                        Some("Group folders do not use worktrees".to_string());
                    return true;
                }
                if rest.is_empty() {
                    self.interaction.status_notice = Some("Allocating worktree...".to_string());
                    self.pending_actions
                        .push_back(AppAction::EnsureThreadWorktree {
                            thread_id: target_thread,
                        });
                } else {
                    let query = parse_term_cwd(rest).unwrap_or_else(|| rest.to_string());
                    if let Some(target_path) = self.resolve_worktree_query_target(&query) {
                        self.interaction.status_notice = Some("Switching worktree...".to_string());
                        self.pending_actions
                            .push_back(AppAction::SwitchThreadWorktree {
                                thread_id: target_thread,
                                target_path,
                            });
                    } else {
                        self.open_worktrees_sidebar_view(Some(query));
                    }
                }
                true
            }
            "/prune" => {
                self.request_prune_worktrees();
                true
            }
            "/autocomplete" => {
                self.execute_autocomplete_command(rest);
                true
            }
            "/agent" => {
                self.execute_agent_command(rest, from_palette);
                true
            }
            "/profile" | "/profiles" => {
                self.execute_profile_command(rest);
                true
            }
            "/theme" => {
                self.apply_theme_by_name(rest);
                true
            }
            "/colors" | "/color" => {
                self.open_theme_picker_on_tab(SettingsModalTab::Colors);
                true
            }
            "/settings" | "/setting" => {
                self.open_theme_picker_on_tab(SettingsModalTab::Settings);
                true
            }
            "/keymap" => {
                self.execute_keymap_command(rest);
                true
            }
            "/mouse" => {
                self.execute_mouse_command(rest);
                true
            }
            "/bind" => {
                self.execute_bind_command(rest);
                true
            }
            "/unbind" => {
                self.execute_unbind_command(rest);
                true
            }
            "/keybinds" | "/binds" => {
                self.execute_keybinds_command(rest);
                true
            }
            "/sidebar" => {
                self.execute_sidebar_layout_command(rest);
                true
            }
            "/clear" => {
                self.execute_clear_command(from_palette);
                true
            }
            "/resume" | "/conversation" | "/conversations" => {
                self.open_session_picker(rest, from_palette);
                true
            }
            "/btw" => {
                let prompt = (!rest.is_empty()).then_some(rest);
                self.open_side_question_modal(SideQuestionContextMode::Btw, prompt);
                true
            }
            "/ask" => {
                let prompt = (!rest.is_empty()).then_some(rest);
                self.open_side_question_modal(SideQuestionContextMode::Ask, prompt);
                true
            }
            "/cd" => {
                self.execute_cd_command(rest, from_palette);
                true
            }
            "/reload" => {
                self.execute_reload_command(rest);
                true
            }
            "/permissions" => {
                self.open_deferred_permissions();
                true
            }
            "/resume-queue" => {
                let target_id = if from_palette {
                    self.selected_or_active_thread_id()
                } else {
                    self.thread_store.active_thread_id.clone()
                };
                if !self.resume_turn_queue_for(&target_id) {
                    self.interaction.status_notice = Some("No queued turns to resume".to_string());
                }
                true
            }
            "/steer" => {
                if rest.is_empty() {
                    self.interaction.status_notice = Some("Usage: /:steer <prompt>".to_string());
                } else {
                    self.submit_steer_prompt(rest);
                }
                true
            }
            "/unqueue" => {
                let target_id = if from_palette {
                    self.selected_or_active_thread_id()
                } else {
                    self.thread_store.active_thread_id.clone()
                };
                let queue_id = self
                    .thread_store
                    .thread_queued_turns
                    .get(&target_id)
                    .and_then(|items| {
                        if rest.is_empty() {
                            items.last().map(|i| i.queue_id.clone())
                        } else if let Ok(idx) = rest.trim().parse::<usize>() {
                            idx.checked_sub(1)
                                .and_then(|zero| items.get(zero))
                                .map(|i| i.queue_id.clone())
                        } else {
                            None
                        }
                    });
                if let Some(qid) = queue_id {
                    let _ = self.pop_queued_prompt_by_id(&target_id, &qid);
                } else {
                    self.interaction.status_notice = Some("No queued turns to pop".to_string());
                }
                true
            }
            "/quit" | "/q" | "/exit" => {
                self.request_quit_with_confirm();
                true
            }
            _ => false,
        }
    }

    pub(crate) fn append_local_join_note(&mut self, target_id: &str, msg: String) {
        let md_note = format!("> ↳ {msg}\n\n");
        if target_id == self.thread_store.active_thread_id {
            if !self.thread_store.active_transcript_md.is_empty() {
                if !self.thread_store.active_transcript_md.ends_with('\n') {
                    self.thread_store.active_transcript_md.push('\n');
                }
                if !self.thread_store.active_transcript_md.ends_with("\n\n") {
                    self.thread_store.active_transcript_md.push('\n');
                }
            }
            self.thread_store.active_transcript_md.push_str(&md_note);
            self.thread_store.thread_transcripts.insert(
                target_id.to_string(),
                self.thread_store.active_transcript_md.clone(),
            );
        } else {
            let buf = self
                .thread_store
                .thread_transcripts
                .entry(target_id.to_string())
                .or_default();
            if !buf.is_empty() {
                if !buf.ends_with('\n') {
                    buf.push('\n');
                }
                if !buf.ends_with("\n\n") {
                    buf.push('\n');
                }
            }
            buf.push_str(&md_note);
        }
        self.thread_store
            .thread_blocks
            .entry(target_id.to_string())
            .or_default()
            .push_join_note(msg);
        super::transcript_helpers::sync_thread_blocks_md(self, target_id);
    }

    pub(crate) fn execute_usage_command(&mut self, from_palette: bool) {
        let target_id = if from_palette {
            self.selected_or_active_thread_id()
        } else {
            self.thread_store.active_thread_id.clone()
        };
        if self.is_group_thread(&target_id) {
            self.interaction.status_notice =
                Some("Group folders do not track context usage".to_string());
            return;
        }
        if self.is_terminal_thread(&target_id) {
            self.interaction.status_notice =
                Some("Shell terminals do not track context usage".to_string());
            return;
        }
        let msg = match self
            .thread_store
            .thread_context_usage
            .get(&target_id)
            .copied()
            .filter(|u| u.window_tokens > 0)
        {
            Some(usage) => {
                let pct = usage.percent();
                let used_fmt = crate::transcript::format_compact_tokens(usage.used_tokens);
                let win_fmt = crate::transcript::format_compact_tokens(usage.window_tokens);
                format!(
                    "Context usage: {used_fmt}/{win_fmt} ({pct}% — {} / {} tokens)",
                    usage.used_tokens, usage.window_tokens
                )
            }
            None => "No context usage reported yet".to_string(),
        };
        self.interaction.status_notice = Some(msg.clone());
        if !target_id.is_empty() {
            self.append_local_join_note(&target_id, msg);
        }
        self.pending_actions
            .push_back(AppAction::FetchProviderQuota {
                thread_id: (!target_id.is_empty()).then_some(target_id),
            });
    }

    pub fn execute_snapshots_command(&mut self, rest: &str, from_palette: bool) {
        let target_id = if from_palette {
            self.selected_or_active_thread_id()
        } else {
            self.thread_store.active_thread_id.clone()
        };
        match rest.trim().to_ascii_lowercase().as_str() {
            "" => {
                if self.is_snapshots_visible() {
                    self.exit_snapshots_timeline();
                    self.sync_focus_out();
                } else {
                    self.open_snapshots_timeline(Some(&target_id), None);
                }
            }
            "open" => self.open_snapshots_timeline(Some(&target_id), None),
            "close" | "off" | "exit" => {
                if self.is_snapshots_visible() {
                    self.exit_snapshots_timeline();
                    self.sync_focus_out();
                }
            }
            "refresh" => {
                let tid = self
                    .interaction
                    .snapshots_timeline
                    .as_ref()
                    .map(|tl| tl.thread_id.clone())
                    .unwrap_or(target_id);
                if tid.is_empty() || self.is_group_thread(&tid) || self.is_terminal_thread(&tid) {
                    self.set_typed_notice(
                        StatusNoticeKind::Warning,
                        "Snapshots timeline is only available for agent threads",
                        None,
                    );
                    return;
                }
                if !self.is_snapshots_visible() {
                    self.open_snapshots_timeline(Some(&tid), None);
                } else {
                    self.pending_actions
                        .push_back(AppAction::ListSnapshots { thread_id: tid });
                    self.set_typed_notice(StatusNoticeKind::Info, "Refreshing snapshots...", None);
                }
            }
            _ => self.set_persistent_notice("Usage: /:snapshots [open|close|refresh]"),
        }
    }

    pub fn execute_checkpoint_command(&mut self, rest: &str, from_palette: bool) {
        let target_id = if from_palette {
            self.selected_or_active_thread_id()
        } else {
            self.thread_store.active_thread_id.clone()
        };
        if target_id.is_empty()
            || self.is_group_thread(&target_id)
            || self.is_terminal_thread(&target_id)
        {
            self.set_typed_notice(
                StatusNoticeKind::Warning,
                "Checkpoints are only available for agent threads",
                None,
            );
            return;
        }
        let (open_timeline, label) = parse_checkpoint_args(rest);
        if open_timeline && label.is_none() {
            self.open_snapshots_timeline(Some(&target_id), None);
            return;
        }
        self.pending_actions.push_back(AppAction::CreateSnapshot {
            thread_id: target_id.clone(),
            label,
            pinned: true,
        });
        if open_timeline {
            self.open_snapshots_timeline(Some(&target_id), None);
        }
        self.set_typed_notice(StatusNoticeKind::Info, "Saving checkpoint...", None);
    }
}
