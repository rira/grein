use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::keymap::BindableAction;

use super::command_registry::{CommandSpec, COMMAND_SPECS};
use super::types::{App, FocusedPane};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlashPopupCandidate {
    pub command: String,
    pub arg_hint: &'static str,
    pub description: String,
}

fn find_spec(name: &str) -> Option<&'static CommandSpec> {
    COMMAND_SPECS.iter().find(|s| {
        s.name.eq_ignore_ascii_case(name) || s.aliases.iter().any(|a| a.eq_ignore_ascii_case(name))
    })
}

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
    if cmd.starts_with(trimmed) {
        Some(0)
    } else if cmd.to_ascii_lowercase().starts_with(&trimmed.to_ascii_lowercase()) {
        Some(1)
    } else if name_part.contains(query_low) {
        Some(2)
    } else {
        None
    }
}

impl App {
    pub fn slash_popup_candidates(&self) -> Vec<SlashPopupCandidate> {
        if self.focused_pane != FocusedPane::Composer
            || self.has_active_modal()
            || self.transcript_search.editing
            || self.worktree_autocomplete_open
            || self.slash_popup_dismissed
            || self.active_is_group()
            || self.active_is_terminal()
        {
            return Vec::new();
        }
        if self.input_buffer.contains('\n') || self.input_buffer.contains('\r') {
            return Vec::new();
        }
        let trimmed = self.input_buffer.trim_start();
        if !trimmed.starts_with('/') || trimmed.chars().any(char::is_whitespace) {
            return Vec::new();
        }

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
            for name in ["clear", "resume", "conversation", "conversations"] {
                let (arg_hint, desc) = find_spec(name)
                    .map(|s| (s.arg_hint, s.description))
                    .unwrap_or(("", ""));
                push_unique_candidate(
                    &mut pool,
                    SlashPopupCandidate {
                        command: format!("/{name}"),
                        arg_hint,
                        description: desc.to_string(),
                    },
                );
            }
            if let Some(cmds) = self.thread_commands.get(&self.active_thread_id) {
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
        }

        ranked.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        ranked.into_iter().map(|(_, _, c)| c).collect()
    }

    pub fn has_visible_slash_popup(&self) -> bool {
        !self.slash_popup_candidates().is_empty()
    }

    pub fn selected_slash_popup_index(&self, len: usize) -> usize {
        if len == 0 {
            0
        } else {
            self.slash_popup_idx.min(len - 1)
        }
    }

    fn sync_composer_completion_to_slash_selection(&mut self, chosen_command: &str) {
        if let Some(ref mut ac) = self.composer_completion {
            if let Some(pos) = ac.matches.iter().position(|m| m.full_text == chosen_command) {
                ac.selected_idx = pos;
            }
        }
    }

    fn apply_slash_popup_completion(&mut self, command: &str, with_trailing_space: bool) {
        let next = if with_trailing_space {
            format!("{command} ")
        } else {
            command.to_string()
        };
        self.input_buffer = next;
        self.cursor_position = self.input_buffer.len();
        self.composer_desired_col = None;
        self.composer_completion_dismissed = false;
        self.slash_popup_dismissed = false;
        self.slash_popup_idx = 0;
        self.status_notice = None;
        self.sync_worktree_autocomplete(true);
        self.sync_composer_completion();
    }

    pub(super) fn handle_key_slash_popup(&mut self, key: KeyEvent) -> bool {
        let candidates = self.slash_popup_candidates();
        if candidates.is_empty() {
            return false;
        }
        let len = candidates.len();
        let idx = self.selected_slash_popup_index(len);
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);
        let no_mods = !ctrl && !alt && !shift;

        if let Some(action) = self.keymap.match_composer_completion_key(key) {
            match action {
                BindableAction::AcceptCompletion => {
                    let chosen = candidates[idx].command.clone();
                    self.apply_slash_popup_completion(&chosen, false);
                    return true;
                }
                BindableAction::NextCompletion => {
                    let next = (idx + 1) % len;
                    self.slash_popup_idx = next;
                    let cmd = candidates[next].command.clone();
                    self.sync_composer_completion_to_slash_selection(&cmd);
                    return true;
                }
                BindableAction::PrevCompletion => {
                    let prev = (idx + len - 1) % len;
                    self.slash_popup_idx = prev;
                    let cmd = candidates[prev].command.clone();
                    self.sync_composer_completion_to_slash_selection(&cmd);
                    return true;
                }
                BindableAction::DismissCompletion => {
                    self.slash_popup_dismissed = true;
                    self.composer_completion = None;
                    self.composer_completion_dismissed = true;
                    return true;
                }
                _ => {}
            }
        }

        if no_mods {
            match key.code {
                KeyCode::Down => {
                    let next = (idx + 1) % len;
                    self.slash_popup_idx = next;
                    let cmd = candidates[next].command.clone();
                    self.sync_composer_completion_to_slash_selection(&cmd);
                    return true;
                }
                KeyCode::Up => {
                    let prev = (idx + len - 1) % len;
                    self.slash_popup_idx = prev;
                    let cmd = candidates[prev].command.clone();
                    self.sync_composer_completion_to_slash_selection(&cmd);
                    return true;
                }
                KeyCode::Right if self.cursor_position == self.input_buffer.len() => {
                    let chosen = &candidates[idx].command;
                    if !self.input_buffer.trim().eq_ignore_ascii_case(chosen) {
                        let cmd = chosen.clone();
                        self.apply_slash_popup_completion(&cmd, false);
                        return true;
                    }
                    return false;
                }
                KeyCode::Enter => {
                    let selected = &candidates[idx];
                    if self.input_buffer.trim().eq_ignore_ascii_case(&selected.command) {
                        return false;
                    }
                    if selected.arg_hint.starts_with('<') {
                        let cmd = selected.command.clone();
                        self.apply_slash_popup_completion(&cmd, true);
                        return true;
                    }
                    let cmd = selected.command.clone();
                    self.input_buffer.clear();
                    self.cursor_position = 0;
                    self.composer_desired_col = None;
                    self.slash_popup_idx = 0;
                    self.slash_popup_dismissed = false;
                    self.submit_composer_prompt(cmd);
                    return true;
                }
                _ => {}
            }
        }

        false
    }
}
