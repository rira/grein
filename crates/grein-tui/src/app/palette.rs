use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::search::clamp_char_boundary;

use super::editing::{is_altgr_char, prev_word_boundary};
use super::types::{App, FocusedPane};

pub fn palette_command_specs() -> &'static [(&'static str, &'static str)] {
    &[
        ("agent", "Open agent picker or spawn sibling thread"),
        ("profile", "Open profile picker or create profile root"),
        ("mode", "Open mode picker or set agent mode"),
        ("model", "Open model picker or set agent model"),
        ("effort", "Open reasoning effort picker or set effort"),
        ("theme", "Open theme picker or set theme"),
        ("colors", "Customize theme color overrides"),
        ("color", "Customize theme color overrides"),
        ("settings", "Open global settings modal"),
        ("setting", "Open global settings modal"),
        ("keymap", "Switch keymap preset (standard|macos)"),
        ("bind", "Bind WRITE key: :bind <action> <chord>"),
        ("unbind", "Reset/unbind action: :unbind <action>"),
        ("keybinds", "Show live keybindings"),
        ("sidebar", "Configure sidebar width/dynamic/overflow"),
        ("worktree", "Ensure or switch thread worktree"),
        ("worktrees", "Switch to Worktrees sidebar view"),
        ("prune", "Prune stale git worktrees"),
        ("autocomplete", "Toggle inline word autocomplete (on|off)"),
        ("term", "Spawn terminal shell [path]"),
        ("fork", "Fork selected branch"),
        ("new", "Create new root agent thread [path] [title]"),
        ("rename", "Rename thread"),
        ("join", "Join branch into parent"),
        ("copy", "Copy reply/screen/code/all"),
        ("clear", "Reset ACP session and clear transcript"),
        ("cd", "Change active thread working directory"),
        ("zoom", "Toggle sidebar zoom"),
        ("help", "Open keybindings help"),
        ("reload", "Reload client (or --server to restart daemon)"),
        ("quit", "Quit Grein"),
        ("q", "Quit Grein"),
        ("exit", "Quit Grein"),
    ]
}

impl App {
    pub fn open_command_palette(&mut self, initial: &str) {
        self.status_notice = None;
        self.pending_g_prefix = false;
        self.rename_prompt = None;
        self.worktree_filter_active = false;
        self.sidebar_hidden = false;
        self.focused_pane = FocusedPane::Tree;
        self.palette_active = true;
        self.palette_input = initial.to_string();
        self.palette_cursor = self.palette_input.len();
        self.palette_match_idx = 0;
    }

    pub fn palette_suggestions(&self) -> Vec<(String, String)> {
        let trimmed = self
            .palette_input
            .trim_start_matches([':', '/'])
            .trim_start();
        let needle = trimmed
            .split_whitespace()
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        let mut prefix_matches = Vec::new();
        let mut substring_matches = Vec::new();
        for &(cmd, desc) in palette_command_specs() {
            if needle.is_empty() || cmd.starts_with(&needle) {
                prefix_matches.push((cmd.to_string(), desc.to_string()));
            } else if cmd.contains(&needle) || desc.to_ascii_lowercase().contains(&needle) {
                substring_matches.push((cmd.to_string(), desc.to_string()));
            }
        }
        self.append_provider_palette_suggestions(
            &needle,
            &mut prefix_matches,
            &mut substring_matches,
        );
        prefix_matches.extend(substring_matches);
        prefix_matches
    }

    pub(crate) fn normalize_slash_alias(trimmed: &str) -> std::borrow::Cow<'_, str> {
        let mut parts = trimmed.splitn(2, char::is_whitespace);
        let head = parts.next().unwrap_or("");
        let rest = parts.next().unwrap_or("").trim();
        let canonical = match head.to_ascii_lowercase().as_str() {
            "/color" => "/colors",
            "/setting" => "/settings",
            _ => return std::borrow::Cow::Borrowed(trimmed),
        };
        if rest.is_empty() {
            std::borrow::Cow::Borrowed(canonical)
        } else {
            std::borrow::Cow::Owned(format!("{canonical} {rest}"))
        }
    }

    pub fn execute_sidebar_command(&mut self, raw: &str) {
        let trimmed = raw.trim().trim_start_matches([':', '/']).trim();
        if trimmed.is_empty() {
            return;
        }
        let raw_slash = format!("/{trimmed}");
        let normalized = Self::normalize_slash_alias(&raw_slash);
        if !self.execute_slash_command(normalized.as_ref(), true)
            && !self.try_execute_provider_palette_command(trimmed)
        {
            let cmd_name = trimmed.split_whitespace().next().unwrap_or(trimmed);
            self.status_notice = Some(format!("Unknown sidebar command: :{cmd_name}"));
        }
    }

    pub(super) fn handle_key_palette(&mut self, key: KeyEvent) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);
        let pos = clamp_char_boundary(&self.palette_input, self.palette_cursor);
        let suggestions = self.palette_suggestions();

        match (key.code, ctrl, alt) {
            (KeyCode::Esc, false, false) | (KeyCode::Char('c' | 'C'), true, false) => {
                self.palette_active = false;
                self.palette_input.clear();
                self.palette_cursor = 0;
                self.palette_match_idx = 0;
            }
            (KeyCode::Enter, false, false) => {
                let raw = std::mem::take(&mut self.palette_input);
                self.palette_active = false;
                self.palette_cursor = 0;
                self.palette_match_idx = 0;
                if !raw.trim().is_empty() {
                    self.execute_sidebar_command(&raw);
                }
            }
            (KeyCode::Tab, false, false) => {
                if !suggestions.is_empty() {
                    let idx = self.palette_match_idx.min(suggestions.len() - 1);
                    self.palette_input = suggestions[idx].0.clone();
                    self.palette_cursor = self.palette_input.len();
                    self.palette_match_idx = 0;
                }
            }
            (KeyCode::Up, false, false) | (KeyCode::Char('p' | 'P'), true, false)
                if !shift || key.code != KeyCode::Up =>
            {
                if !suggestions.is_empty() {
                    let len = suggestions.len();
                    let cur = self.palette_match_idx.min(len - 1);
                    self.palette_match_idx = (cur + len - 1) % len;
                }
            }
            (KeyCode::Down, false, false) | (KeyCode::Char('n' | 'N'), true, false)
                if !shift || key.code != KeyCode::Down =>
            {
                if !suggestions.is_empty() {
                    let len = suggestions.len();
                    let cur = self.palette_match_idx.min(len - 1);
                    self.palette_match_idx = (cur + 1) % len;
                }
            }
            (KeyCode::Char('a' | 'A'), true, false) | (KeyCode::Home, false, false) => {
                self.palette_cursor = 0;
            }
            (KeyCode::Char('e' | 'E'), true, false) | (KeyCode::End, false, false) => {
                self.palette_cursor = self.palette_input.len();
            }
            (KeyCode::Char('u' | 'U'), true, false) => {
                self.palette_input.drain(..pos);
                self.palette_cursor = 0;
                self.palette_match_idx = 0;
            }
            (KeyCode::Char('w' | 'W'), true, false) => {
                let start = prev_word_boundary(&self.palette_input, pos);
                self.palette_input.drain(start..pos);
                self.palette_cursor = start;
                self.palette_match_idx = 0;
            }
            (KeyCode::Left, false, false) if !shift && pos > 0 => {
                if let Some((idx, _)) = self.palette_input[..pos].char_indices().next_back() {
                    self.palette_cursor = idx;
                }
            }
            (KeyCode::Right, false, false) if !shift && pos < self.palette_input.len() => {
                if let Some(ch) = self.palette_input[pos..].chars().next() {
                    self.palette_cursor = pos + ch.len_utf8();
                }
            }
            (KeyCode::Backspace, false, false) => {
                if self.palette_input.is_empty() {
                    self.palette_active = false;
                    self.palette_cursor = 0;
                    self.palette_match_idx = 0;
                } else if pos > 0 {
                    if let Some((idx, _)) = self.palette_input[..pos].char_indices().next_back() {
                        self.palette_input.remove(idx);
                        self.palette_cursor = idx;
                        self.palette_match_idx = 0;
                    }
                }
            }
            (KeyCode::Delete, false, false) if pos < self.palette_input.len() => {
                self.palette_input.remove(pos);
                self.palette_cursor = pos;
                self.palette_match_idx = 0;
            }
            (KeyCode::Char('v' | 'V'), true, false) => {
                self.paste_from_clipboard();
            }
            (KeyCode::Char(c), _, _) if is_altgr_char(c, ctrl, alt) => {
                self.palette_input.insert(pos, c);
                self.palette_cursor = pos + c.len_utf8();
                self.palette_match_idx = 0;
            }
            _ => {}
        }
    }
}
