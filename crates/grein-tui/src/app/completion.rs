use std::path::PathBuf;

use crate::autocomplete::{
    extract_history_words, extract_transcript_identifiers, is_token_char, AutocompleteContext,
    AutocompleteFactory, BorrowedAutocompleteContext, CompletionMode,
};

use super::command_registry::{resolve_composer_arg_candidates, static_grein_command_names};
use super::editing::clamp_char_boundary;
use super::types::{App, AppAction, FocusedPane};

impl App {
    fn build_slash_commands_for_input(&self, trimmed_input: &str) -> Vec<String> {
        let mut slash_commands = Vec::new();
        if trimmed_input.starts_with("/:") {
            slash_commands.extend(
                static_grein_command_names()
                    .iter()
                    .map(|&s| format!("/:{s}")),
            );
        } else if trimmed_input.starts_with('/') {
            for cmd in [
                "/clear",
                "/resume",
                "/conversation",
                "/conversations",
                "/btw",
                "/ask",
            ] {
                slash_commands.push(cmd.to_string());
            }
            if let Some(cmds) = self.thread_store.thread_commands.get(&self.thread_store.active_thread_id) {
                for cmd in cmds {
                    let name = cmd.name.trim();
                    if !name.is_empty() {
                        let normalized = if name.starts_with('/') {
                            name.to_string()
                        } else {
                            format!("/{name}")
                        };
                        if !slash_commands.iter().any(|existing| existing == &normalized) {
                            slash_commands.push(normalized);
                        }
                    }
                }
            }
        }
        slash_commands
    }

    fn build_git_branches_for_completion(&self) -> Vec<String> {
        let mut git_branches: Vec<String> = self
            .worktree_panel.worktrees
            .iter()
            .filter_map(|w| w.branch.clone())
            .filter(|b| !b.trim().is_empty())
            .collect();
        if let Some(branch) = self
            .thread_store.thread_meta
            .get(&self.thread_store.active_thread_id)
            .and_then(|m| m.git_branch.as_deref())
            .map(str::trim)
            .filter(|b| !b.is_empty())
        {
            if !git_branches.iter().any(|b| b == branch) {
                git_branches.push(branch.to_string());
            }
        }
        git_branches
    }

    #[allow(dead_code)]
    pub(crate) fn build_autocomplete_context(&self) -> AutocompleteContext {
        let cursor = clamp_char_boundary(&self.composer.input_buffer, self.composer.cursor_position);
        let before_cursor = &self.composer.input_buffer[..cursor];
        let trimmed_input = self.composer.input_buffer.trim_start();
        let slash_commands = self.build_slash_commands_for_input(trimmed_input);
        let git_branches = self.build_git_branches_for_completion();

        let transcript_text = if !self.thread_store.active_transcript_md.is_empty() {
            self.thread_store.active_transcript_md.as_str()
        } else {
            self.thread_store.thread_transcripts
                .get(&self.thread_store.active_thread_id)
                .map(String::as_str)
                .unwrap_or("")
        };
        let transcript_slice = if transcript_text.len() > 256 * 1024 {
            let start = clamp_char_boundary(
                transcript_text,
                transcript_text.len().saturating_sub(256 * 1024),
            );
            &transcript_text[start..]
        } else {
            transcript_text
        };
        let transcript_tokens = if transcript_slice.is_empty() {
            Vec::new()
        } else {
            extract_transcript_identifiers(&[transcript_slice], 200)
        };

        let chronological_prompts: Vec<String> = self
            .composer.autocomplete_recent_prompts
            .iter()
            .rev()
            .cloned()
            .collect();
        let history_words = extract_history_words(&chronological_prompts, 200);
        let command_arg_candidates = resolve_composer_arg_candidates(self, before_cursor);

        AutocompleteContext {
            slash_commands,
            command_arg_candidates,
            workspace_files: self.composer.autocomplete_workspace_files.clone(),
            git_branches,
            transcript_tokens,
            recent_prompts: self.composer.autocomplete_recent_prompts.clone(),
            history_words,
        }
    }

    pub(crate) fn has_visible_completion(&self) -> bool {
        self.worktree_panel.worktree_autocomplete_open
            || self.has_visible_slash_popup()
            || self
                .composer.composer_completion
                .as_ref()
                .and_then(|c| c.active())
                .is_some()
    }

    pub fn sync_composer_completion(&mut self) {
        if !self.composer.composer_autocomplete_enabled
            || self.composer.composer_completion_dismissed
            || self.worktree_panel.worktree_autocomplete_open
            || self.interaction.focused_pane != FocusedPane::Composer
            || self.has_active_modal()
            || self.composer.input_buffer.is_empty()
        {
            self.composer.composer_completion = None;
            return;
        }

        let cursor = clamp_char_boundary(&self.composer.input_buffer, self.composer.cursor_position);
        let trimmed_input = self.composer.input_buffer.trim_start();
        if let Some(next_ch) = self.composer.input_buffer[cursor..].chars().next() {
            if is_token_char(next_ch)
                && !trimmed_input.starts_with('/')
                && !trimmed_input.starts_with('!')
            {
                self.composer.composer_completion = None;
                return;
            }
        }

        let mode = if trimmed_input.starts_with("/:") {
            CompletionMode::GreinCommand
        } else if trimmed_input.starts_with('!') {
            CompletionMode::Shell
        } else {
            CompletionMode::LlmPlusShell
        };

        let before_cursor = &self.composer.input_buffer[..cursor];
        let slash_commands = if matches!(mode, CompletionMode::GreinCommand)
            || trimmed_input.starts_with('/')
        {
            self.build_slash_commands_for_input(trimmed_input)
        } else {
            Vec::new()
        };
        let command_arg_candidates = if mode == CompletionMode::GreinCommand {
            resolve_composer_arg_candidates(self, before_cursor)
        } else {
            Vec::new()
        };
        let git_branches = if mode == CompletionMode::LlmPlusShell && !trimmed_input.starts_with('/')
        {
            self.build_git_branches_for_completion()
        } else {
            Vec::new()
        };

        let cwd = self
            .effective_thread_cwd(&self.thread_store.active_thread_id)
            .map(PathBuf::from);
        let home = std::env::var_os("HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from);
        let path_env = if mode == CompletionMode::Shell {
            std::env::var_os("PATH")
        } else {
            None
        };

        let host = AutocompleteFactory::for_mode(mode);
        let need_transcript =
            mode == CompletionMode::LlmPlusShell && !trimmed_input.starts_with('/');

        self.composer.composer_completion = if need_transcript {
            let active_thread_id = &self.thread_store.active_thread_id;
            let transcript_text = if !self.thread_store.active_transcript_md.is_empty() {
                self.thread_store.active_transcript_md.as_str()
            } else {
                self.thread_store.thread_transcripts
                    .get(active_thread_id)
                    .map(String::as_str)
                    .unwrap_or("")
            };
            let input_buffer = &self.composer.input_buffer;
            let workspace_files = &self.composer.autocomplete_workspace_files;
            let recent_prompts = &self.composer.autocomplete_recent_prompts;

            self.composer.autocomplete_cache.transcript_tokens_with(
                active_thread_id,
                transcript_text,
                |transcript_tokens| {
                    host.complete(
                        mode,
                        input_buffer,
                        cursor,
                        BorrowedAutocompleteContext {
                            cwd: cwd.as_deref(),
                            home: home.as_deref(),
                            path_env: path_env.as_deref(),
                            slash_commands: &slash_commands,
                            command_arg_candidates: &command_arg_candidates,
                            workspace_files,
                            git_branches: &git_branches,
                            transcript_tokens,
                            recent_prompts,
                            history_words: &[],
                        },
                    )
                },
            )
        } else {
            host.complete(
                mode,
                &self.composer.input_buffer,
                cursor,
                BorrowedAutocompleteContext {
                    cwd: cwd.as_deref(),
                    home: home.as_deref(),
                    path_env: path_env.as_deref(),
                    slash_commands: &slash_commands,
                    command_arg_candidates: &command_arg_candidates,
                    workspace_files: &self.composer.autocomplete_workspace_files,
                    git_branches: &git_branches,
                    transcript_tokens: &[],
                    recent_prompts: &self.composer.autocomplete_recent_prompts,
                    history_words: &[],
                },
            )
        };
    }

    pub fn accept_composer_completion(&mut self) -> bool {
        let Some((token_start, prefix, full_text, suffix, is_full_line)) = self
            .composer.composer_completion
            .as_ref()
            .and_then(|ac| {
                ac.active().map(|s| {
                    (
                        ac.token_start,
                        ac.prefix.clone(),
                        s.full_text.clone(),
                        s.insert_suffix.clone(),
                        s.is_full_line,
                    )
                })
            })
        else {
            return false;
        };
        let pos = clamp_char_boundary(&self.composer.input_buffer, self.composer.cursor_position);
        if !is_full_line
            && (prefix.starts_with('@')
                || (!full_text.starts_with(&prefix) && prefix.starts_with(['~', '.', '/'])))
        {
            let start = clamp_char_boundary(&self.composer.input_buffer, token_start);
            self.composer.input_buffer.replace_range(start..pos, &full_text);
            self.composer.cursor_position = start + full_text.len();
        } else {
            self.composer.input_buffer.insert_str(pos, &suffix);
            self.composer.cursor_position = pos + suffix.len();
        }
        self.composer.composer_history.reset_navigation();
        self.composer.composer_desired_col = None;
        self.composer.composer_completion_dismissed = false;
        self.interaction.status_notice = None;
        self.sync_worktree_autocomplete(true);
        self.sync_composer_completion();
        true
    }

    pub(super) fn execute_autocomplete_command(&mut self, rest: &str) {
        let arg = rest.trim().to_ascii_lowercase();
        let target = match arg.as_str() {
            "" => Some(!self.composer.composer_autocomplete_enabled),
            "status" => {
                let state = if self.composer.composer_autocomplete_enabled {
                    "on"
                } else {
                    "off"
                };
                self.interaction.status_notice = Some(format!("Composer autocomplete: {state}"));
                None
            }
            "on" | "true" | "1" | "yes" => Some(true),
            "off" | "false" | "0" | "no" => Some(false),
            _ => {
                self.interaction.status_notice = Some("Usage: /:autocomplete [on|off|status]".to_string());
                None
            }
        };
        if let Some(enabled) = target {
            self.composer.composer_autocomplete_enabled = enabled;
            if enabled {
                self.composer.composer_completion_dismissed = false;
                self.sync_composer_completion();
            } else {
                self.composer.composer_completion = None;
            }
            let val = if enabled { "on" } else { "off" };
            self.pending_actions.push_back(AppAction::SaveUiPreference {
                key: "composer_autocomplete".to_string(),
                value: val.to_string(),
            });
            self.interaction.status_notice = Some(format!("Composer autocomplete: {val}"));
        }
    }
}
