use std::cmp::Reverse;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::keymap::BindableAction;
use crate::render::fuzzy_match_positions;
use crate::search::clamp_char_boundary;

use super::command_registry::{resolve_arg_candidates, COMMAND_SPECS};
use super::editing::{is_altgr_char, prev_word_boundary};
use super::types::{App, FocusedPane};

pub fn palette_command_specs() -> &'static [(&'static str, &'static str)] {
    super::command_registry::palette_command_specs()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaletteEntry {
    pub name: String,
    pub category: &'static str,
    pub arg_hint: &'static str,
    pub description: String,
    pub bindable_action: Option<BindableAction>,
    pub name_match_positions: Vec<usize>,
    pub desc_match_positions: Vec<usize>,
}

fn score_command_match(
    name: &str,
    aliases: &[&str],
    category: &str,
    description: &str,
    needle: &str,
) -> Option<(i32, Vec<usize>, Vec<usize>)> {
    let needle_low = needle.to_ascii_lowercase();
    let name_low = name.to_ascii_lowercase();
    let name_match = fuzzy_match_positions(name, needle);
    let desc_match = fuzzy_match_positions(description, needle);
    let cat_match = fuzzy_match_positions(category, needle);

    let name_positions = name_match.as_ref().map(|(_, p)| p.clone()).unwrap_or_default();
    let desc_positions = desc_match.as_ref().map(|(_, p)| p.clone()).unwrap_or_default();

    let score = if name_low == needle_low {
        1_000_000
    } else if aliases.iter().any(|a| a.eq_ignore_ascii_case(needle)) {
        900_000
    } else if name_low.starts_with(&needle_low) {
        500_000 + name_match.as_ref().map_or(0, |(s, _)| *s)
    } else if aliases
        .iter()
        .any(|a| a.to_ascii_lowercase().starts_with(&needle_low))
    {
        400_000
            + aliases
                .iter()
                .filter_map(|a| fuzzy_match_positions(a, needle).map(|(s, _)| s))
                .max()
                .unwrap_or(0)
    } else if let Some((s, _)) = name_match {
        100_000 + s
    } else if let Some(best_alias) = aliases
        .iter()
        .filter_map(|a| fuzzy_match_positions(a, needle).map(|(s, _)| s))
        .max()
    {
        50_000 + best_alias
    } else if let Some((s, _)) = desc_match {
        s
    } else if let Some((s, _)) = cat_match {
        s - 50
    } else {
        return None;
    };

    Some((score, name_positions, desc_positions))
}

impl App {
    pub fn open_command_palette(&mut self, initial: &str) {
        self.status_notice = None;
        self.pending_g_prefix = false;
        self.rename_prompt = None;
        self.worktree_filter_active = false;
        self.palette_active = true;
        self.palette_input = initial.to_string();
        self.palette_cursor = self.palette_input.len();
        self.palette_match_idx = 0;
    }

    pub fn palette_entries(&self) -> Vec<PaletteEntry> {
        let trimmed = self
            .palette_input
            .trim_start_matches([':', '/'])
            .trim_start();
        let needle = trimmed.split_whitespace().next().unwrap_or("");

        let mut provider_pairs = Vec::new();
        let mut provider_sub = Vec::new();
        self.append_provider_palette_suggestions("", &mut provider_pairs, &mut provider_sub);
        provider_pairs.extend(provider_sub);
        provider_pairs.retain(|(cmd, _)| !COMMAND_SPECS.iter().any(|s| s.name == cmd));

        if needle.is_empty() {
            let mut out: Vec<PaletteEntry> = COMMAND_SPECS
                .iter()
                .map(|spec| PaletteEntry {
                    name: spec.name.to_string(),
                    category: spec.category,
                    arg_hint: spec.arg_hint,
                    description: spec.description.to_string(),
                    bindable_action: spec.bindable_action,
                    name_match_positions: Vec::new(),
                    desc_match_positions: Vec::new(),
                })
                .collect();
            for (cmd, desc) in provider_pairs {
                out.push(PaletteEntry {
                    name: cmd,
                    category: "Agents",
                    arg_hint: "[title]",
                    description: desc,
                    bindable_action: None,
                    name_match_positions: Vec::new(),
                    desc_match_positions: Vec::new(),
                });
            }
            return out;
        }

        let mut scored: Vec<(i32, usize, PaletteEntry)> = Vec::new();
        for (order_idx, spec) in COMMAND_SPECS.iter().enumerate() {
            if let Some((score, name_pos, desc_pos)) = score_command_match(
                spec.name,
                spec.aliases,
                spec.category,
                spec.description,
                needle,
            ) {
                scored.push((
                    score,
                    order_idx,
                    PaletteEntry {
                        name: spec.name.to_string(),
                        category: spec.category,
                        arg_hint: spec.arg_hint,
                        description: spec.description.to_string(),
                        bindable_action: spec.bindable_action,
                        name_match_positions: name_pos,
                        desc_match_positions: desc_pos,
                    },
                ));
            }
        }

        let base_idx = COMMAND_SPECS.len();
        for (offset, (cmd, desc)) in provider_pairs.into_iter().enumerate() {
            if let Some((score, name_pos, desc_pos)) =
                score_command_match(&cmd, &[], "Agents", &desc, needle)
            {
                scored.push((
                    score,
                    base_idx + offset,
                    PaletteEntry {
                        name: cmd,
                        category: "Agents",
                        arg_hint: "[title]",
                        description: desc,
                        bindable_action: None,
                        name_match_positions: name_pos,
                        desc_match_positions: desc_pos,
                    },
                ));
            }
        }

        scored.sort_by_key(|(score, order_idx, _)| (Reverse(*score), *order_idx));
        scored.into_iter().map(|(_, _, entry)| entry).collect()
    }

    pub fn palette_suggestions(&self) -> Vec<(String, String)> {
        self.palette_entries()
            .into_iter()
            .map(|e| (e.name, e.description))
            .collect()
    }

    pub fn palette_arg_candidates(&self) -> Option<(usize, usize, String, Vec<String>)> {
        let pos = clamp_char_boundary(&self.palette_input, self.palette_cursor);
        let before_cursor = &self.palette_input[..pos];
        let trimmed_start_offset = before_cursor.len()
            - before_cursor
                .trim_start_matches([':', '/', ' ', '\t'])
                .len();
        let trimmed_before = &before_cursor[trimmed_start_offset..];
        if !trimmed_before.contains(char::is_whitespace) {
            return None;
        }
        let arg_start = before_cursor.rfind(char::is_whitespace).map_or(0, |i| {
            i + before_cursor[i..].chars().next().map_or(1, char::len_utf8)
        });
        let arg_prefix = &before_cursor[arg_start..pos];
        let prefix_tokens_str = before_cursor[trimmed_start_offset..arg_start].trim();
        let tokens_before: Vec<&str> = prefix_tokens_str.split_whitespace().collect();
        if tokens_before.is_empty() {
            return None;
        }
        let candidates = resolve_arg_candidates(self, &tokens_before);
        if candidates.is_empty() {
            return None;
        }

        let mut filtered = Vec::new();
        if arg_prefix.is_empty() {
            filtered = candidates;
        } else {
            let prefix_low = arg_prefix.to_ascii_lowercase();
            for cand in &candidates {
                if cand.starts_with(arg_prefix) {
                    filtered.push(cand.clone());
                }
            }
            for cand in &candidates {
                if cand.to_ascii_lowercase().starts_with(&prefix_low)
                    && !filtered.iter().any(|existing| existing == cand)
                {
                    filtered.push(cand.clone());
                }
            }
        }
        (!filtered.is_empty()).then(|| (arg_start, pos, arg_prefix.to_string(), filtered))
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
        self.execute_palette_command(raw, true);
    }

    pub(crate) fn execute_palette_command(&mut self, raw: &str, from_palette: bool) {
        let trimmed = raw.trim().trim_start_matches([':', '/']).trim();
        if trimmed.is_empty() {
            return;
        }
        let raw_slash = format!("/{trimmed}");
        let normalized = Self::normalize_slash_alias(&raw_slash);
        if !self.execute_slash_command(normalized.as_ref(), from_palette)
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
        let entries = self.palette_entries();
        let arg_completion = self.palette_arg_candidates();
        let nav_len = arg_completion
            .as_ref()
            .map_or(entries.len(), |(_, _, _, cands)| cands.len());

        match (key.code, ctrl, alt) {
            (KeyCode::Esc, false, false) | (KeyCode::Char('c' | 'C'), true, false) => {
                self.palette_active = false;
                self.palette_input.clear();
                self.palette_cursor = 0;
                self.palette_match_idx = 0;
            }
            (KeyCode::Enter, false, false) => {
                let raw = std::mem::take(&mut self.palette_input);
                let from_palette = self.focused_pane == FocusedPane::Tree;
                let match_idx = self.palette_match_idx;
                self.palette_active = false;
                self.palette_cursor = 0;
                self.palette_match_idx = 0;
                let trimmed = raw.trim().trim_start_matches([':', '/']).trim();
                if !trimmed.is_empty() {
                    let has_args = trimmed.contains(char::is_whitespace);
                    let cmd_to_run = if !has_args && !entries.is_empty() {
                        entries[match_idx.min(entries.len() - 1)].name.clone()
                    } else {
                        trimmed.to_string()
                    };
                    self.execute_palette_command(&cmd_to_run, from_palette);
                } else if match_idx > 0 && !entries.is_empty() {
                    let cmd_to_run = entries[match_idx.min(entries.len() - 1)].name.clone();
                    self.execute_palette_command(&cmd_to_run, from_palette);
                }
            }
            (KeyCode::Tab, false, false) => {
                if let Some((arg_start, end_pos, _, cands)) = arg_completion {
                    let idx = self.palette_match_idx.min(cands.len() - 1);
                    let chosen = &cands[idx];
                    self.palette_input.replace_range(arg_start..end_pos, chosen);
                    self.palette_cursor = arg_start + chosen.len();
                    self.palette_match_idx = 0;
                } else if !entries.is_empty() {
                    let idx = self.palette_match_idx.min(entries.len() - 1);
                    let chosen = &entries[idx];
                    let before_cursor = &self.palette_input[..pos];
                    let trimmed_start_offset = before_cursor.len()
                        - before_cursor
                            .trim_start_matches([':', '/', ' ', '\t'])
                            .len();
                    let token_before = &before_cursor[trimmed_start_offset..];
                    if !token_before.contains(char::is_whitespace) {
                        if !token_before.eq_ignore_ascii_case(&chosen.name) {
                            self.palette_input
                                .replace_range(trimmed_start_offset..pos, &chosen.name);
                            self.palette_cursor = trimmed_start_offset + chosen.name.len();
                            self.palette_match_idx = 0;
                        } else if !self.palette_input[pos..].starts_with(' ')
                            && !chosen.arg_hint.is_empty()
                        {
                            self.palette_input.insert(pos, ' ');
                            self.palette_cursor = pos + 1;
                            self.palette_match_idx = 0;
                        }
                    }
                }
            }
            (KeyCode::Up, false, false) | (KeyCode::Char('p' | 'P'), true, false)
                if !shift || key.code != KeyCode::Up =>
            {
                if nav_len > 0 {
                    let cur = self.palette_match_idx.min(nav_len - 1);
                    self.palette_match_idx = (cur + nav_len - 1) % nav_len;
                }
            }
            (KeyCode::Down, false, false) | (KeyCode::Char('n' | 'N'), true, false)
                if !shift || key.code != KeyCode::Down =>
            {
                if nav_len > 0 {
                    let cur = self.palette_match_idx.min(nav_len - 1);
                    self.palette_match_idx = (cur + 1) % nav_len;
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
