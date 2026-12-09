use std::str::FromStr;

use crate::keymap::{resolve_provider, BindableAction, KeymapPreset};
use crate::split::SplitDirection;
use crate::theme::SettingsModalTab;

#[path = "slash_extra.rs"]
mod slash_extra;

use super::pickers::{find_config_option, match_config_choice};
use super::transcript_ops::{CopyMode, TranscriptScroll};
use super::types::{App, AppAction, FocusedPane, SidebarMode};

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

    pub(crate) fn execute_bindable_action(&mut self, action: BindableAction) {
        match action {
            BindableAction::EnterManageMode => {
                if self.focused_pane == FocusedPane::Tree {
                    self.toggle_composer_tree_focus();
                } else {
                    self.focus_tree();
                    if self.sidebar_view == super::types::SidebarView::Worktrees {
                        self.maybe_fetch_selected_worktree_diff(false);
                    }
                }
            }
            BindableAction::ToggleZoom => {
                self.toggle_sidebar_zoom();
            }
            BindableAction::ToggleWorktrees => {
                self.toggle_worktrees_sidebar_view();
            }
            BindableAction::ScrollUp => {
                if self.sidebar_view == super::types::SidebarView::Worktrees
                    && self.focused_pane == FocusedPane::Tree
                {
                    self.worktree_diff_scroll = self.worktree_diff_scroll.saturating_sub(10);
                } else {
                    let target_id = self.transcript_scroll_target_id();
                    if self.is_terminal_thread(&target_id) {
                        self.pending_actions.push_back(AppAction::PtyScroll {
                            thread_id: target_id,
                            delta: 5,
                        });
                    } else {
                        self.scroll_target_transcript(TranscriptScroll::Up(10));
                    }
                }
            }
            BindableAction::ScrollDown => {
                if self.sidebar_view == super::types::SidebarView::Worktrees
                    && self.focused_pane == FocusedPane::Tree
                {
                    self.worktree_diff_scroll = self
                        .worktree_diff_scroll
                        .saturating_add(10)
                        .min(self.worktree_diff_max_scroll);
                } else {
                    let target_id = self.transcript_scroll_target_id();
                    if self.is_terminal_thread(&target_id) {
                        self.pending_actions.push_back(AppAction::PtyScroll {
                            thread_id: target_id,
                            delta: -5,
                        });
                    } else {
                        self.scroll_target_transcript(TranscriptScroll::Down(10));
                    }
                }
            }
            BindableAction::PrevSibling => {
                self.cycle_sibling_thread(false);
            }
            BindableAction::NextSibling => {
                self.cycle_sibling_thread(true);
            }
            BindableAction::TreeUp => {
                self.step_sibling_at_current_depth(false);
            }
            BindableAction::TreeDown => {
                self.step_sibling_at_current_depth(true);
            }
            BindableAction::TreeParent => {
                self.ascend_to_parent_thread();
            }
            BindableAction::TreeChild => {
                self.descend_to_child_thread();
            }
            BindableAction::JumpTerminal => {
                self.open_or_jump_to_terminal();
            }
            BindableAction::NewAgent => {
                self.status_notice = None;
                self.pending_actions.push_back(AppAction::CreateRoot {
                    title: None,
                    cwd: None,
                });
            }
            BindableAction::NewTerminal => {
                if self.focused_pane == FocusedPane::Tree
                    && self.sidebar_view == super::types::SidebarView::Worktrees
                {
                    if let Some(entry) = self.selected_worktree_entry() {
                        self.dispatch_create_terminal(
                            Some(self.active_thread_id.clone()),
                            Some(entry.path),
                        );
                        self.sidebar_view = super::types::SidebarView::Grein;
                        return;
                    }
                }
                let parent_id = self.selected_or_active_thread_id();
                let parent = (!parent_id.is_empty()).then_some(parent_id);
                self.dispatch_create_terminal(parent, None);
            }
            BindableAction::NewRootTerminal => {
                let cwd = if self.focused_pane == FocusedPane::Tree
                    && self.sidebar_view == super::types::SidebarView::Worktrees
                {
                    self.selected_worktree_entry().map(|entry| {
                        self.sidebar_view = super::types::SidebarView::Grein;
                        entry.path
                    })
                } else {
                    None
                };
                self.dispatch_create_terminal(None, cwd);
            }
            BindableAction::ForkThread => {
                let source_thread_id = self.selected_or_active_thread_id();
                self.status_notice = None;
                if self.is_group_thread(&source_thread_id) {
                    self.pending_actions.push_back(AppAction::CreateAgentThread {
                        title: None,
                        cwd: None,
                        parent_thread_id: Some(source_thread_id),
                        agent_provider: None,
                    });
                } else {
                    self.pending_actions.push_back(AppAction::ForkBranch {
                        source_thread_id,
                        title: None,
                    });
                }
            }
            BindableAction::Worktree => {
                let thread_id = self.selected_or_active_thread_id();
                if self.is_group_thread(&thread_id) {
                    self.status_notice = Some("Group folders do not use worktrees".to_string());
                } else {
                    self.status_notice = Some("Allocating worktree...".to_string());
                    self.pending_actions
                        .push_back(AppAction::EnsureThreadWorktree { thread_id });
                }
            }
            BindableAction::CommandPalette => {
                self.open_command_palette("");
            }
            BindableAction::QuickSwitch => {
                self.open_quick_switcher();
            }
            BindableAction::Help => {
                self.open_help_modal();
            }
            BindableAction::ToggleCards => {
                self.toggle_transcript_cards();
            }
            BindableAction::CopyReply => {
                self.copy_transcript_content(CopyMode::LastReply);
            }
            BindableAction::Quit => {
                self.request_quit_with_confirm();
            }
            BindableAction::FocusNextPane => {
                self.cycle_split_focus(true);
            }
            BindableAction::FocusPrevPane => {
                self.cycle_split_focus(false);
            }
            BindableAction::FocusPaneLeft
            | BindableAction::FocusPaneRight
            | BindableAction::FocusPaneUp
            | BindableAction::FocusPaneDown => {
                let dir = match action {
                    BindableAction::FocusPaneLeft => SplitDirection::Left,
                    BindableAction::FocusPaneRight => SplitDirection::Right,
                    BindableAction::FocusPaneUp => SplitDirection::Up,
                    _ => SplitDirection::Down,
                };
                self.execute_focus_pane_direction(action, dir);
            }
            BindableAction::AcceptCompletion
            | BindableAction::NextCompletion
            | BindableAction::PrevCompletion
            | BindableAction::DismissCompletion => {}
        }
    }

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
            "/copy" => {
                match rest.to_ascii_lowercase().as_str() {
                    "" => self.copy_transcript_content(CopyMode::LastReply),
                    "code" => self.copy_transcript_content(CopyMode::CodeBlock),
                    "all" => self.copy_transcript_content(CopyMode::All),
                    _ => {
                        self.status_notice = Some("Usage: /copy [code|all]".to_string());
                    }
                }
                true
            }
            "/commands" => {
                let active_id = self.active_thread_id.clone();
                if let Some(cmds) = self.thread_commands.get(&active_id).cloned() {
                    if !cmds.is_empty() {
                        self.record_agent_commands_note(&active_id, &cmds);
                        return true;
                    }
                }
                self.status_notice = Some("Fetching agent commands...".to_string());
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
                let active_id = self.active_thread_id.clone();
                if query.is_empty() {
                    self.pending_actions
                        .push_back(AppAction::OpenConfigPicker {
                            thread_id: active_id,
                            config_id: target_config_id.to_string(),
                        });
                    return true;
                }
                if let Some(opt) = self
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
                        self.status_notice =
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
                        Some(self.selected_or_active_thread_id())
                    } else {
                        Some(self.active_thread_id.clone())
                    }
                } else {
                    self.threads
                        .iter()
                        .find(|t| t.id == rest || t.title == rest)
                        .map(|t| t.id.clone())
                };
                if let Some(id) = target_id {
                    self.request_delete_thread(id);
                } else {
                    self.status_notice = Some(format!("Unknown context: {rest}"));
                }
                true
            }
            "/branch" | "/fork" | "/grein" => {
                let title = (!rest.is_empty()).then(|| rest.to_string());
                let source_thread_id = if from_palette {
                    self.selected_or_active_thread_id()
                } else {
                    self.active_thread_id.clone()
                };
                self.status_notice = None;
                if self.is_group_thread(&source_thread_id) {
                    self.pending_actions.push_back(AppAction::CreateAgentThread {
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
                    self.active_thread_id.clone()
                };
                let parent_thread_id = self.is_group_thread(&target_id).then_some(target_id);
                self.status_notice = None;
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
                        self.status_notice = Some("Usage: /rename <new title>".to_string());
                    }
                } else {
                    let thread_id = if from_palette {
                        self.selected_or_active_thread_id()
                    } else {
                        self.active_thread_id.clone()
                    };
                    self.status_notice = None;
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
                    self.selected_or_active_thread_id()
                } else {
                    self.active_thread_id.clone()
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
                    Some(self.active_thread_id.clone())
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
                    self.active_thread_id.clone()
                };
                if self.is_group_thread(&target_thread) {
                    self.status_notice = Some("Group folders do not use worktrees".to_string());
                    return true;
                }
                if rest.is_empty() {
                    self.status_notice = Some("Allocating worktree...".to_string());
                    self.pending_actions
                        .push_back(AppAction::EnsureThreadWorktree {
                            thread_id: target_thread,
                        });
                } else {
                    let query = parse_term_cwd(rest).unwrap_or_else(|| rest.to_string());
                    if let Some(target_path) = self.resolve_worktree_query_target(&query) {
                        self.status_notice = Some("Switching worktree...".to_string());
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
            "/cd" => {
                self.execute_cd_command(rest, from_palette);
                true
            }
            "/reload" => {
                self.execute_reload_command(rest);
                true
            }
            "/quit" | "/q" | "/exit" => {
                self.request_quit_with_confirm();
                true
            }
            _ => false,
        }
    }

    fn execute_usage_command(&mut self, from_palette: bool) {
        let target_id = if from_palette {
            self.selected_or_active_thread_id()
        } else {
            self.active_thread_id.clone()
        };
        if self.is_group_thread(&target_id) {
            self.status_notice = Some("Group folders do not track context usage".to_string());
            return;
        }
        if self.is_terminal_thread(&target_id) {
            self.status_notice = Some("Shell terminals do not track context usage".to_string());
            return;
        }
        let msg = match self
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
        self.status_notice = Some(msg.clone());

        let md_note = format!("> ↳ {msg}\n\n");
        if target_id == self.active_thread_id {
            if !self.active_transcript_md.is_empty() {
                if !self.active_transcript_md.ends_with('\n') {
                    self.active_transcript_md.push('\n');
                }
                if !self.active_transcript_md.ends_with("\n\n") {
                    self.active_transcript_md.push('\n');
                }
            }
            self.active_transcript_md.push_str(&md_note);
            self.thread_transcripts
                .insert(target_id.clone(), self.active_transcript_md.clone());
        } else {
            let buf = self.thread_transcripts.entry(target_id.clone()).or_default();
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
        self.thread_blocks
            .entry(target_id.clone())
            .or_default()
            .push_join_note(msg);
        crate::runner::sync_thread_blocks_md(self, &target_id);
    }

    fn execute_sidebar_layout_command(&mut self, rest: &str) {
        let tokens: Vec<&str> = rest.split_whitespace().collect();
        if tokens.is_empty() {
            self.status_notice = Some(self.sidebar_layout.summary());
            return;
        }
        let first = tokens[0].to_ascii_lowercase();
        match first.as_str() {
            "dynamic" | "auto" => {
                self.sidebar_layout.mode = SidebarMode::Dynamic;
                self.pending_actions.push_back(AppAction::SaveUiPreference {
                    key: "sidebar_mode".to_string(),
                    value: "dynamic".to_string(),
                });
                if let Some(min_tok) = tokens.get(1) {
                    if let Ok(v) = min_tok.trim_end_matches('%').parse::<u16>() {
                        let clamped = v.clamp(10, 50);
                        self.sidebar_layout.min_pct = clamped;
                        if self.sidebar_layout.max_pct < clamped {
                            self.sidebar_layout.max_pct = clamped;
                            self.pending_actions.push_back(AppAction::SaveUiPreference {
                                key: "sidebar_max_pct".to_string(),
                                value: self.sidebar_layout.max_pct.to_string(),
                            });
                        }
                        self.pending_actions.push_back(AppAction::SaveUiPreference {
                            key: "sidebar_min_pct".to_string(),
                            value: clamped.to_string(),
                        });
                    }
                }
                if let Some(max_tok) = tokens.get(2) {
                    if let Ok(v) = max_tok.trim_end_matches('%').parse::<u16>() {
                        let clamped = v.clamp(self.sidebar_layout.min_pct, 60);
                        self.sidebar_layout.max_pct = clamped;
                        self.pending_actions.push_back(AppAction::SaveUiPreference {
                            key: "sidebar_max_pct".to_string(),
                            value: clamped.to_string(),
                        });
                    }
                }
            }
            "fixed" => {
                self.sidebar_layout.mode = SidebarMode::Fixed;
                self.pending_actions.push_back(AppAction::SaveUiPreference {
                    key: "sidebar_mode".to_string(),
                    value: "fixed".to_string(),
                });
                if let Some(val_tok) = tokens.get(1) {
                    if let Some(pct_str) = val_tok.strip_suffix('%') {
                        if let Ok(v) = pct_str.parse::<u16>() {
                            let clamped = v.clamp(10, 60);
                            self.sidebar_layout.fixed_pct = Some(clamped);
                            self.pending_actions.push_back(AppAction::SaveUiPreference {
                                key: "sidebar_fixed_pct".to_string(),
                                value: clamped.to_string(),
                            });
                        }
                    } else if let Ok(v) = val_tok.parse::<u16>() {
                        let clamped = v.clamp(16, 80);
                        self.sidebar_layout.fixed_cols = clamped;
                        self.sidebar_layout.fixed_pct = None;
                        self.pending_actions.push_back(AppAction::SaveUiPreference {
                            key: "sidebar_fixed_cols".to_string(),
                            value: clamped.to_string(),
                        });
                        self.pending_actions.push_back(AppAction::SaveUiPreference {
                            key: "sidebar_fixed_pct".to_string(),
                            value: String::new(),
                        });
                    }
                }
            }
            "min" => {
                if let Some(val_tok) = tokens.get(1) {
                    if let Ok(v) = val_tok.trim_end_matches('%').parse::<u16>() {
                        let clamped = v.clamp(10, 50);
                        self.sidebar_layout.min_pct = clamped;
                        self.pending_actions.push_back(AppAction::SaveUiPreference {
                            key: "sidebar_min_pct".to_string(),
                            value: clamped.to_string(),
                        });
                        if self.sidebar_layout.max_pct < clamped {
                            self.sidebar_layout.max_pct = clamped;
                            self.pending_actions.push_back(AppAction::SaveUiPreference {
                                key: "sidebar_max_pct".to_string(),
                                value: clamped.to_string(),
                            });
                        }
                    } else {
                        self.status_notice = Some("Usage: :sidebar min <10..50%>".to_string());
                        return;
                    }
                } else {
                    self.status_notice = Some("Usage: :sidebar min <10..50%>".to_string());
                    return;
                }
            }
            "max" => {
                if let Some(val_tok) = tokens.get(1) {
                    if let Ok(v) = val_tok.trim_end_matches('%').parse::<u16>() {
                        let clamped = v.clamp(self.sidebar_layout.min_pct, 60);
                        self.sidebar_layout.max_pct = clamped;
                        self.pending_actions.push_back(AppAction::SaveUiPreference {
                            key: "sidebar_max_pct".to_string(),
                            value: clamped.to_string(),
                        });
                    } else {
                        self.status_notice = Some("Usage: :sidebar max <min..60%>".to_string());
                        return;
                    }
                } else {
                    self.status_notice = Some("Usage: :sidebar max <min..60%>".to_string());
                    return;
                }
            }
            "overflow" => {
                let next = match tokens.get(1).map(|s| s.to_ascii_lowercase()).as_deref() {
                    Some("on" | "true" | "1" | "yes") => true,
                    Some("off" | "false" | "0" | "no") => false,
                    None => !self.sidebar_layout.overflow,
                    _ => {
                        self.status_notice = Some("Usage: :sidebar overflow <on|off>".to_string());
                        return;
                    }
                };
                self.sidebar_layout.overflow = next;
                self.pending_actions.push_back(AppAction::SaveUiPreference {
                    key: "sidebar_overflow".to_string(),
                    value: if next { "on" } else { "off" }.to_string(),
                });
            }
            other => {
                if let Some(pct_str) = other.strip_suffix('%') {
                    if let Ok(v) = pct_str.parse::<u16>() {
                        let clamped = v.clamp(10, 60);
                        self.sidebar_layout.mode = SidebarMode::Fixed;
                        self.sidebar_layout.fixed_pct = Some(clamped);
                        self.pending_actions.push_back(AppAction::SaveUiPreference {
                            key: "sidebar_mode".to_string(),
                            value: "fixed".to_string(),
                        });
                        self.pending_actions.push_back(AppAction::SaveUiPreference {
                            key: "sidebar_fixed_pct".to_string(),
                            value: clamped.to_string(),
                        });
                    } else {
                        self.status_notice = Some(
                            "Usage: :sidebar [dynamic [min max]|fixed <cols|pct%>|min <%>|max <%>|overflow <on|off>]"
                                .to_string(),
                        );
                        return;
                    }
                } else if let Ok(v) = other.parse::<u16>() {
                    let clamped = v.clamp(16, 80);
                    self.sidebar_layout.mode = SidebarMode::Fixed;
                    self.sidebar_layout.fixed_cols = clamped;
                    self.sidebar_layout.fixed_pct = None;
                    self.pending_actions.push_back(AppAction::SaveUiPreference {
                        key: "sidebar_mode".to_string(),
                        value: "fixed".to_string(),
                    });
                    self.pending_actions.push_back(AppAction::SaveUiPreference {
                        key: "sidebar_fixed_cols".to_string(),
                        value: clamped.to_string(),
                    });
                    self.pending_actions.push_back(AppAction::SaveUiPreference {
                        key: "sidebar_fixed_pct".to_string(),
                        value: String::new(),
                    });
                } else {
                    self.status_notice = Some(
                        "Usage: :sidebar [dynamic [min max]|fixed <cols|pct%>|min <%>|max <%>|overflow <on|off>]"
                            .to_string(),
                    );
                    return;
                }
            }
        }
        self.maybe_queue_terminal_resize();
        self.status_notice = Some(self.sidebar_layout.summary());
    }

    fn execute_bind_command(&mut self, rest: &str) {
        let mut parts = rest.splitn(2, char::is_whitespace);
        let action_str = parts.next().unwrap_or("").trim();
        let chord_str = parts.next().unwrap_or("").trim();
        if action_str.is_empty() {
            self.execute_keybinds_command("");
            return;
        }
        let Some(action) = BindableAction::from_str(action_str) else {
            let names: Vec<&str> = BindableAction::all().iter().map(|a| a.as_str()).collect();
            self.status_notice = Some(format!(
                "Unknown action '{action_str}'. Try: {}",
                names.join(", ")
            ));
            return;
        };
        if chord_str.is_empty() {
            self.status_notice = Some(format!(
                "{} = {} (usage: :bind {} <chord>)",
                action.as_str(),
                self.keymap.display_for(action),
                action.as_str()
            ));
            return;
        }
        match self.keymap.bind(action, chord_str) {
            Ok(canonical) => {
                self.pending_actions
                    .push_back(AppAction::SaveKeybindingPreference {
                        action: action.as_str().to_string(),
                        binding: canonical,
                    });
                self.status_notice = Some(format!(
                    "Bound {} -> {}",
                    action.as_str(),
                    self.keymap.display_for(action)
                ));
            }
            Err(err) => {
                self.status_notice = Some(format!("Invalid keybind: {err}"));
            }
        }
    }

    fn execute_unbind_command(&mut self, rest: &str) {
        let action_str = rest.trim();
        if action_str.is_empty() {
            self.status_notice = Some("Usage: :unbind <action>".to_string());
            return;
        }
        let Some(action) = BindableAction::from_str(action_str) else {
            self.status_notice = Some(format!("Unknown action '{action_str}'"));
            return;
        };
        self.keymap.unbind(action);
        self.pending_actions
            .push_back(AppAction::RemoveKeybindingPreference {
                action: action.as_str().to_string(),
            });
        self.status_notice = Some(format!(
            "Reset {} -> {}",
            action.as_str(),
            self.keymap.display_for(action)
        ));
    }

    fn execute_keybinds_command(&mut self, rest: &str) {
        if rest.trim().eq_ignore_ascii_case("custom") {
            let custom = self.keymap.custom_entries();
            if custom.is_empty() {
                self.status_notice = Some("No custom keybindings; defaults active".to_string());
            } else {
                let summary = custom
                    .into_iter()
                    .map(|(a, d)| format!("{}={d}", a.as_str()))
                    .collect::<Vec<_>>()
                    .join(" · ");
                self.status_notice = Some(format!("Custom keybinds: {summary}"));
            }
            return;
        }
        let summary = self
            .keymap
            .all_entries()
            .into_iter()
            .map(|(a, d)| format!("{}={d}", a.as_str()))
            .collect::<Vec<_>>()
            .join(" · ");
        self.status_notice = Some(format!("WRITE keybinds: {summary}"));
    }

    fn execute_keymap_command(&mut self, rest: &str) {
        let trimmed = rest.trim();
        if trimmed.is_empty() {
            self.status_notice = Some(self.keymap.preset.current_status_notice());
            return;
        }
        let next_profile = if trimmed.eq_ignore_ascii_case("auto") {
            None
        } else {
            match KeymapPreset::from_str(trimmed) {
                Ok(KeymapPreset::MacOs) => Some("macos".to_string()),
                Ok(KeymapPreset::Standard) => Some("linux".to_string()),
                Err(err) => {
                    self.status_notice = Some(err);
                    return;
                }
            }
        };
        self.keymap_profile = next_profile.clone();
        let provider = resolve_provider(self.keymap_profile.as_deref());
        self.keymap = self.keymap.with_provider_preserving_custom(&*provider);
        self.pending_actions
            .push_back(AppAction::SaveKeymapProfile {
                profile: next_profile,
            });
        self.status_notice = Some(self.keymap.preset.status_notice());
    }

    pub(crate) fn set_mouse_capture_enabled(&mut self, enabled: bool) {
        self.mouse_capture = enabled;
        self.pending_actions
            .push_back(AppAction::SetMouseCapture(enabled));
        self.pending_actions.push_back(AppAction::SaveUiPreference {
            key: "mouse_capture".to_string(),
            value: if enabled { "true" } else { "false" }.to_string(),
        });
        let msg = if enabled {
            "Mouse capture ON".to_string()
        } else {
            "Mouse capture OFF (native terminal selection & Cmd+C active; :mouse to re-enable)"
                .to_string()
        };
        self.set_persistent_notice(msg);
    }

    fn execute_mouse_command(&mut self, rest: &str) {
        let trimmed = rest.trim().to_ascii_lowercase();
        let next = match trimmed.as_str() {
            "" => !self.mouse_capture,
            "on" | "true" | "1" | "yes" => true,
            "off" | "false" | "0" | "no" => false,
            _ => {
                self.status_notice = Some("Usage: :mouse [on|off]".to_string());
                return;
            }
        };
        self.set_mouse_capture_enabled(next);
    }
}
