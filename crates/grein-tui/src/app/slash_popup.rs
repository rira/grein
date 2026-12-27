use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::PathBuf;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::autocomplete::{extract_active_token, AutocompleteFactory, PopupCacheKey};
use crate::keymap::BindableAction;

use super::command_registry::COMMAND_SPECS;
use super::editing::clamp_char_boundary;
use super::types::{App, FocusedPane};

pub type SlashPopupCandidate = crate::autocomplete::PopupCandidate;

fn push_unique_candidate(out: &mut Vec<SlashPopupCandidate>, cand: SlashPopupCandidate) {
    if !out
        .iter()
        .any(|existing| existing.command.eq_ignore_ascii_case(&cand.command))
    {
        out.push(cand);
    }
}

fn rank_command_match(cmd: &str, trimmed: &str, query_low: &str) -> Option<u8> {
    if query_low.is_empty() {
        return Some(0);
    }
    let name_part = cmd.trim_start_matches(['/', ':']).to_ascii_lowercase();
    if cmd.eq_ignore_ascii_case(trimmed) {
        Some(0)
    } else if cmd.starts_with(trimmed) {
        Some(1)
    } else if cmd
        .to_ascii_lowercase()
        .starts_with(&trimmed.to_ascii_lowercase())
    {
        Some(2)
    } else if name_part.contains(query_low) {
        Some(3)
    } else {
        None
    }
}

fn fingerprint_thread_commands(app: &App) -> u64 {
    let mut hasher = DefaultHasher::new();
    if let Some(cmds) = app
        .thread_store
        .thread_commands
        .get(&app.thread_store.active_thread_id)
    {
        cmds.len().hash(&mut hasher);
        for cmd in cmds {
            cmd.name.hash(&mut hasher);
            cmd.description.hash(&mut hasher);
            cmd.arg_hint.hash(&mut hasher);
        }
    }
    hasher.finish()
}

fn fingerprint_recent_shell_prompts(app: &App) -> u64 {
    let mut hasher = DefaultHasher::new();
    for prompt in &app.composer.autocomplete_recent_prompts {
        if prompt.trim_start().starts_with('!') {
            prompt.hash(&mut hasher);
        }
    }
    hasher.finish()
}

fn fingerprint_shell_env() -> u64 {
    let mut hasher = DefaultHasher::new();
    std::env::var_os("HOME").hash(&mut hasher);
    std::env::var_os("PATH").hash(&mut hasher);
    hasher.finish()
}

impl App {
    fn compute_slash_or_colon_popup_candidates(&self, trimmed: &str) -> Vec<SlashPopupCandidate> {
        let mut ranked: Vec<(u8, usize, SlashPopupCandidate)> = Vec::new();

        if let Some(after_colon) = trimmed.strip_prefix("/:") {
            let query_low = after_colon.to_ascii_lowercase();
            let mut pool: Vec<SlashPopupCandidate> = Vec::new();
            for spec in COMMAND_SPECS {
                push_unique_candidate(
                    &mut pool,
                    SlashPopupCandidate {
                        command: format!("/:{}", spec.name),
                        arg_hint: spec.arg_hint,
                        description: spec.description.to_string(),
                    },
                );
            }
            if !query_low.is_empty() {
                for spec in COMMAND_SPECS {
                    for &alias in spec.aliases {
                        push_unique_candidate(
                            &mut pool,
                            SlashPopupCandidate {
                                command: format!("/:{alias}"),
                                arg_hint: spec.arg_hint,
                                description: spec.description.to_string(),
                            },
                        );
                    }
                }
            }
            for (idx, cand) in pool.into_iter().enumerate() {
                if let Some(tier) = rank_command_match(&cand.command, trimmed, &query_low) {
                    ranked.push((tier, idx, cand));
                }
            }
        } else {
            let after_slash = &trimmed[1..];
            let query_low = after_slash.to_ascii_lowercase();
            let mut pool: Vec<SlashPopupCandidate> = Vec::new();
            if let Some(cmds) = self
                .thread_store
                .thread_commands
                .get(&self.thread_store.active_thread_id)
            {
                for cmd in cmds {
                    let clean = cmd.name.trim();
                    if clean.is_empty() {
                        continue;
                    }
                    let normalized = if clean.starts_with('/') {
                        clean.to_string()
                    } else {
                        format!("/{clean}")
                    };
                    push_unique_candidate(
                        &mut pool,
                        SlashPopupCandidate {
                            command: normalized,
                            arg_hint: "",
                            description: cmd.description.trim().to_string(),
                        },
                    );
                }
            }
            for (idx, cand) in pool.into_iter().enumerate() {
                if let Some(tier) = rank_command_match(&cand.command, trimmed, &query_low) {
                    ranked.push((tier, idx, cand));
                }
            }
            if ranked.is_empty() && !query_low.is_empty() {
                let mut colon_pool: Vec<SlashPopupCandidate> = Vec::new();
                for spec in COMMAND_SPECS {
                    push_unique_candidate(
                        &mut colon_pool,
                        SlashPopupCandidate {
                            command: format!("/:{}", spec.name),
                            arg_hint: spec.arg_hint,
                            description: format!(
                                "Grein command (use /:{}) — {}",
                                spec.name, spec.description
                            ),
                        },
                    );
                }
                for spec in COMMAND_SPECS {
                    for &alias in spec.aliases {
                        push_unique_candidate(
                            &mut colon_pool,
                            SlashPopupCandidate {
                                command: format!("/:{alias}"),
                                arg_hint: spec.arg_hint,
                                description: format!(
                                    "Grein command (use /:{alias}) — {}",
                                    spec.description
                                ),
                            },
                        );
                    }
                }
                let colon_query = format!("/:{after_slash}");
                for (idx, cand) in colon_pool.into_iter().enumerate() {
                    if let Some(tier) = rank_command_match(&cand.command, &colon_query, &query_low)
                    {
                        ranked.push((tier, idx, cand));
                    }
                }
            }
        }

        ranked.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        ranked.into_iter().map(|(_, _, c)| c).collect()
    }

    pub fn slash_popup_candidates(&self) -> Vec<SlashPopupCandidate> {
        if self.interaction.focused_pane != FocusedPane::Composer
            || self.has_active_modal()
            || self.interaction.transcript_search.editing
            || self.worktree_panel.worktree_autocomplete_open
            || self.composer.slash_popup_dismissed
            || self.active_is_group()
            || self.active_is_terminal()
        {
            return Vec::new();
        }
        if self.composer.input_buffer.contains('\n') || self.composer.input_buffer.contains('\r') {
            return Vec::new();
        }
        let trimmed = self.composer.input_buffer.trim_start();
        let is_shell = trimmed.starts_with('!');
        let is_slash = trimmed.starts_with('/');
        if !is_shell && !is_slash {
            return Vec::new();
        }
        if is_slash && trimmed.chars().any(char::is_whitespace) {
            return Vec::new();
        }

        let cwd = if is_shell {
            self.effective_thread_cwd(&self.thread_store.active_thread_id)
        } else {
            None
        };
        let key = PopupCacheKey {
            input: self.composer.input_buffer.clone(),
            cursor_position: self.composer.cursor_position,
            thread_id: self.thread_store.active_thread_id.clone(),
            commands_fingerprint: if is_slash && !trimmed.starts_with("/:") {
                fingerprint_thread_commands(self)
            } else {
                0
            },
            cwd: cwd.clone(),
            recent_prompts_fingerprint: if is_shell {
                fingerprint_recent_shell_prompts(self)
            } else {
                0
            },
            env_fingerprint: if is_shell { fingerprint_shell_env() } else { 0 },
        };

        self.composer
            .autocomplete_cache
            .get_or_compute_popup(key, || {
                if is_shell {
                    let cursor = clamp_char_boundary(
                        &self.composer.input_buffer,
                        self.composer.cursor_position,
                    );
                    let cwd_path = cwd.as_deref().map(PathBuf::from);
                    let home = std::env::var_os("HOME")
                        .filter(|v| !v.is_empty())
                        .map(PathBuf::from);
                    let path_env = std::env::var_os("PATH");
                    AutocompleteFactory::shell_popup_candidates(
                        &self.composer.input_buffer,
                        cursor,
                        cwd_path.as_deref(),
                        home.as_deref(),
                        path_env.as_deref(),
                        &self.composer.autocomplete_recent_prompts,
                    )
                } else {
                    self.compute_slash_or_colon_popup_candidates(trimmed)
                }
            })
    }

    pub fn has_visible_slash_popup(&self) -> bool {
        !self.slash_popup_candidates().is_empty()
    }

    pub fn selected_slash_popup_index(&self, len: usize) -> usize {
        if len == 0 {
            0
        } else {
            self.composer.slash_popup_idx.min(len - 1)
        }
    }

    pub fn slash_popup_candidate_arg_hint<'a>(&'a self, cand: &'a SlashPopupCandidate) -> &'a str {
        if !cand.arg_hint.is_empty() {
            return cand.arg_hint;
        }
        let cmd_key = cand.command.trim_start_matches('/');
        if cmd_key.starts_with(':') {
            return "";
        }
        self.thread_store
            .thread_commands
            .get(&self.thread_store.active_thread_id)
            .and_then(|cmds| {
                cmds.iter().find(|c| {
                    c.name
                        .trim()
                        .trim_start_matches('/')
                        .eq_ignore_ascii_case(cmd_key)
                })
            })
            .and_then(|c| c.arg_hint.as_deref())
            .map(str::trim)
            .unwrap_or("")
    }

    fn sync_composer_completion_to_slash_selection(&mut self, chosen_command: &str) {
        if let Some(ref mut ac) = self.composer.composer_completion {
            if let Some(pos) = ac
                .matches
                .iter()
                .position(|m| m.full_text == chosen_command)
            {
                ac.selected_idx = pos;
            }
        }
    }

    fn apply_slash_popup_completion(&mut self, command: &str, with_trailing_space: bool) {
        let is_shell = self.composer.input_buffer.trim_start().starts_with('!');
        if is_shell {
            let is_full_line_recent =
                command.trim_start().starts_with('!') && command.contains(char::is_whitespace);
            if is_full_line_recent {
                self.composer.input_buffer = if with_trailing_space {
                    format!("{command} ")
                } else {
                    command.to_string()
                };
                self.composer.cursor_position = self.composer.input_buffer.len();
            } else if let Some(tok) =
                extract_active_token(&self.composer.input_buffer, self.composer.cursor_position)
            {
                let start = tok.token_start;
                let end = tok.token_end;
                let replacement = if with_trailing_space {
                    format!("{command} ")
                } else {
                    command.to_string()
                };
                self.composer
                    .input_buffer
                    .replace_range(start..end, &replacement);
                self.composer.cursor_position = start + replacement.len();
            } else {
                self.composer.input_buffer = command.to_string();
                self.composer.cursor_position = self.composer.input_buffer.len();
            }
        } else {
            let next = if with_trailing_space {
                format!("{command} ")
            } else {
                command.to_string()
            };
            self.composer.input_buffer = next;
            self.composer.cursor_position = self.composer.input_buffer.len();
        }
        self.composer.composer_history.reset_navigation();
        self.composer.composer_desired_col = None;
        self.composer.composer_completion_dismissed = false;
        self.composer.slash_popup_dismissed = false;
        self.composer.slash_popup_idx = 0;
        self.interaction.status_notice = None;
        self.sync_worktree_autocomplete(true);
        self.sync_composer_completion();
    }

    pub(super) fn handle_key_slash_popup(&mut self, key: KeyEvent) -> bool {
        let candidates = self.slash_popup_candidates();
        if candidates.is_empty() {
            return false;
        }
        let is_shell = self.composer.input_buffer.trim_start().starts_with('!');
        let len = candidates.len();
        let idx = self.selected_slash_popup_index(len);
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);
        let no_mods = !ctrl && !alt && !shift;

        if let Some(action) = self.ui_prefs.keymap.match_composer_completion_key(key) {
            match action {
                BindableAction::AcceptCompletion => {
                    let chosen = candidates[idx].command.clone();
                    if is_shell {
                        let same_non_dir = extract_active_token(
                            &self.composer.input_buffer,
                            self.composer.cursor_position,
                        )
                        .is_some_and(|tok| tok.prefix == chosen && !chosen.ends_with('/'));
                        if same_non_dir {
                            return true;
                        }
                    }
                    self.apply_slash_popup_completion(&chosen, false);
                    return true;
                }
                BindableAction::NextCompletion => {
                    let next = (idx + 1) % len;
                    self.composer.slash_popup_idx = next;
                    let cmd = candidates[next].command.clone();
                    self.sync_composer_completion_to_slash_selection(&cmd);
                    return true;
                }
                BindableAction::PrevCompletion => {
                    let prev = (idx + len - 1) % len;
                    self.composer.slash_popup_idx = prev;
                    let cmd = candidates[prev].command.clone();
                    self.sync_composer_completion_to_slash_selection(&cmd);
                    return true;
                }
                BindableAction::DismissCompletion => {
                    self.composer.slash_popup_dismissed = true;
                    self.composer.composer_completion = None;
                    self.composer.composer_completion_dismissed = true;
                    return true;
                }
                _ => {}
            }
        }

        if no_mods {
            match key.code {
                KeyCode::Down => {
                    let next = (idx + 1) % len;
                    self.composer.slash_popup_idx = next;
                    let cmd = candidates[next].command.clone();
                    self.sync_composer_completion_to_slash_selection(&cmd);
                    return true;
                }
                KeyCode::Up => {
                    let prev = (idx + len - 1) % len;
                    self.composer.slash_popup_idx = prev;
                    let cmd = candidates[prev].command.clone();
                    self.sync_composer_completion_to_slash_selection(&cmd);
                    return true;
                }
                KeyCode::Right
                    if self.composer.cursor_position == self.composer.input_buffer.len() =>
                {
                    let chosen = &candidates[idx].command;
                    let already_matches = if is_shell {
                        extract_active_token(
                            &self.composer.input_buffer,
                            self.composer.cursor_position,
                        )
                        .is_some_and(|tok| tok.prefix.eq_ignore_ascii_case(chosen))
                    } else {
                        self.composer
                            .input_buffer
                            .trim()
                            .eq_ignore_ascii_case(chosen)
                    };
                    if !already_matches {
                        let cmd = chosen.clone();
                        self.apply_slash_popup_completion(&cmd, false);
                        return true;
                    }
                    return false;
                }
                KeyCode::Enter => {
                    if is_shell {
                        let chosen = candidates[idx].command.clone();
                        let already_matches = extract_active_token(
                            &self.composer.input_buffer,
                            self.composer.cursor_position,
                        )
                        .is_some_and(|tok| tok.prefix.eq_ignore_ascii_case(&chosen))
                            || self
                                .composer
                                .input_buffer
                                .trim()
                                .eq_ignore_ascii_case(&chosen);
                        if already_matches {
                            return false;
                        }
                        self.apply_slash_popup_completion(&chosen, false);
                        let cmd = std::mem::take(&mut self.composer.input_buffer);
                        self.composer.cursor_position = 0;
                        self.composer.composer_desired_col = None;
                        self.composer.slash_popup_idx = 0;
                        self.composer.slash_popup_dismissed = false;
                        self.submit_composer_prompt(cmd);
                        return true;
                    }
                    let trimmed = self.composer.input_buffer.trim();
                    let selected = &candidates[idx];
                    if !trimmed.starts_with("/:") && selected.command.starts_with("/:") {
                        return false;
                    }
                    if trimmed.eq_ignore_ascii_case(&selected.command) {
                        return false;
                    }
                    if !trimmed.starts_with("/:")
                        && candidates
                            .iter()
                            .any(|c| c.command.eq_ignore_ascii_case(trimmed))
                    {
                        return false;
                    }
                    if self.composer.slash_popup_idx == 0 {
                        let is_prefix = selected
                            .command
                            .to_ascii_lowercase()
                            .starts_with(&trimmed.to_ascii_lowercase());
                        let allow_unnavigated_accept = if trimmed.starts_with("/:") {
                            is_prefix || candidates.len() == 1
                        } else {
                            is_prefix && candidates.len() == 1
                        };
                        if !allow_unnavigated_accept {
                            return false;
                        }
                    }
                    if self
                        .slash_popup_candidate_arg_hint(selected)
                        .starts_with('<')
                    {
                        let cmd = selected.command.clone();
                        self.apply_slash_popup_completion(&cmd, true);
                        return true;
                    }
                    let cmd = selected.command.clone();
                    self.composer.input_buffer.clear();
                    self.composer.cursor_position = 0;
                    self.composer.composer_desired_col = None;
                    self.composer.slash_popup_idx = 0;
                    self.composer.slash_popup_dismissed = false;
                    self.submit_composer_prompt(cmd);
                    return true;
                }
                _ => {}
            }
        }

        false
    }
}
