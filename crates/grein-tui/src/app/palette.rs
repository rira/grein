use std::cmp::Reverse;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::fuzzy::{FuzzyMatcher, UnicodeDpFuzzyMatcher};
use crate::keymap::BindableAction;
use crate::ui::apply_edit_key_to;

use super::command_registry::{resolve_arg_candidates, COMMAND_SPECS};
use super::editing::is_paste_key;
use super::types::{App, OverlayModal, PaletteModalState};

const RACE_PALETTE_ENTRIES: &[(&str, &str, &str)] = &[
    (
        "Start Fork-and-Race",
        "Agents",
        "Launch a fork-and-race across providers (:race new)",
    ),
    (
        "Open Race Scorecard",
        "View",
        "Open live Race Scorecard stage view (:race open)",
    ),
    (
        "Open Snapshots Timeline",
        "View",
        "Open workspace snapshots timeline (:snapshots open)",
    ),
    (
        "Save Checkpoint",
        "Session",
        "Save a pinned workspace checkpoint snapshot (:checkpoint)",
    ),
];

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
    let matcher = UnicodeDpFuzzyMatcher;
    let needle_low = needle.to_ascii_lowercase();
    let name_low = name.to_ascii_lowercase();
    let name_match = matcher.match_text(name, needle);
    let desc_match = matcher.match_text(description, needle);
    let cat_match = matcher.match_text(category, needle);

    let name_positions = name_match
        .as_ref()
        .map(|m| m.positions.clone())
        .unwrap_or_default();
    let desc_positions = desc_match
        .as_ref()
        .map(|m| m.positions.clone())
        .unwrap_or_default();

    let score = if name_low == needle_low {
        1_000_000
    } else if aliases.iter().any(|a| a.eq_ignore_ascii_case(needle)) {
        900_000
    } else if name_low.starts_with(&needle_low) {
        500_000 + name_match.as_ref().map_or(0, |m| m.score)
    } else if aliases
        .iter()
        .any(|a| a.to_ascii_lowercase().starts_with(&needle_low))
    {
        400_000
            + aliases
                .iter()
                .filter_map(|a| matcher.match_text(a, needle).map(|m| m.score))
                .max()
                .unwrap_or(0)
    } else if let Some(m) = name_match {
        100_000 + m.score
    } else if let Some(best_alias) = aliases
        .iter()
        .filter_map(|a| matcher.match_text(a, needle).map(|m| m.score))
        .max()
    {
        50_000 + best_alias
    } else if let Some(m) = desc_match {
        m.score
    } else {
        let m = cat_match?;
        m.score - 50
    };

    Some((score, name_positions, desc_positions))
}

impl App {
    pub fn open_command_palette(&mut self, initial: &str) {
        self.prepare_for_modal();
        self.interaction.status_notice = None;
        self.modals.active = Some(OverlayModal::Palette(PaletteModalState {
            input: crate::ui::SingleLineInput::new(initial),
            match_idx: 0,
        }));
    }

    pub fn palette_entries(&self) -> Vec<PaletteEntry> {
        let trimmed = self
            .modals
            .palette()
            .map_or("", |p| p.input.buffer.as_str())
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
            for &(name, category, desc) in RACE_PALETTE_ENTRIES {
                out.push(PaletteEntry {
                    name: name.to_string(),
                    category,
                    arg_hint: "",
                    description: desc.to_string(),
                    bindable_action: None,
                    name_match_positions: Vec::new(),
                    desc_match_positions: Vec::new(),
                });
            }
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

        let race_base_idx = COMMAND_SPECS.len();
        for (offset, &(name, category, desc)) in RACE_PALETTE_ENTRIES.iter().enumerate() {
            if let Some((score, name_pos, desc_pos)) =
                score_command_match(name, &[], category, desc, needle)
            {
                scored.push((
                    score,
                    race_base_idx + offset,
                    PaletteEntry {
                        name: name.to_string(),
                        category,
                        arg_hint: "",
                        description: desc.to_string(),
                        bindable_action: None,
                        name_match_positions: name_pos,
                        desc_match_positions: desc_pos,
                    },
                ));
            }
        }

        let base_idx = COMMAND_SPECS.len() + RACE_PALETTE_ENTRIES.len();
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
        let p = self.modals.palette()?;
        let pos = p.input.clamped_cursor();
        let before_cursor = &p.input.buffer[..pos];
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
        if trimmed.eq_ignore_ascii_case("Start Fork-and-Race") {
            self.execute_race_command("new", from_palette);
            return;
        }
        if trimmed.eq_ignore_ascii_case("Open Race Scorecard") {
            self.execute_race_command("open", from_palette);
            return;
        }
        if trimmed.eq_ignore_ascii_case("Open Snapshots Timeline") {
            self.execute_snapshots_command("open", from_palette);
            return;
        }
        if trimmed.eq_ignore_ascii_case("Save Checkpoint") {
            self.execute_checkpoint_command("", from_palette);
            return;
        }
        let raw_slash = format!("/{trimmed}");
        let normalized = Self::normalize_slash_alias(&raw_slash);
        if !self.execute_slash_command(normalized.as_ref(), from_palette)
            && !self.try_execute_provider_palette_command(trimmed)
        {
            let cmd_name = trimmed.split_whitespace().next().unwrap_or(trimmed);
            self.interaction.status_notice = Some(format!("Unknown sidebar command: :{cmd_name}"));
        }
    }

    pub(super) fn confirm_palette_selection(&mut self, from_mouse_click: bool) {
        let entries = self.palette_entries();
        if from_mouse_click {
            if let Some((arg_start, end_pos, _, cands)) = self.palette_arg_candidates() {
                if let Some(p) = self.modals.palette_mut() {
                    let idx = p.match_idx.min(cands.len() - 1);
                    let chosen = &cands[idx];
                    p.input.buffer.replace_range(arg_start..end_pos, chosen);
                    p.input.cursor = arg_start + chosen.len();
                    p.match_idx = 0;
                }
                return;
            }
        }
        let Some(OverlayModal::Palette(mut p)) = self.modals.active.take() else {
            return;
        };
        let raw = std::mem::take(&mut p.input.buffer);
        let match_idx = p.match_idx;
        let trimmed = raw.trim().trim_start_matches([':', '/']).trim();
        if !trimmed.is_empty() {
            let has_args = trimmed.contains(char::is_whitespace);
            let cmd_to_run = if !has_args && !entries.is_empty() {
                entries[match_idx.min(entries.len() - 1)].name.clone()
            } else {
                trimmed.to_string()
            };
            self.execute_palette_command(&cmd_to_run, true);
        } else if !entries.is_empty() {
            let cmd_to_run = entries[match_idx.min(entries.len() - 1)].name.clone();
            self.execute_palette_command(&cmd_to_run, true);
        }
    }

    pub(super) fn handle_key_palette(&mut self, key: KeyEvent) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);
        let Some(p) = self.modals.palette() else {
            return;
        };
        let pos = p.input.clamped_cursor();
        let entries = self.palette_entries();
        let arg_completion = self.palette_arg_candidates();
        let nav_len = arg_completion
            .as_ref()
            .map_or(entries.len(), |(_, _, _, cands)| cands.len());

        match (key.code, ctrl, alt) {
            (KeyCode::Esc, false, false) | (KeyCode::Char('c' | 'C'), true, false) => {
                self.modals.active = None;
            }
            (KeyCode::Enter, false, false) => {
                self.confirm_palette_selection(false);
            }
            (KeyCode::Tab, false, false) => {
                if let Some((arg_start, end_pos, _, cands)) = arg_completion {
                    if let Some(p) = self.modals.palette_mut() {
                        let idx = p.match_idx.min(cands.len() - 1);
                        let chosen = &cands[idx];
                        p.input.buffer.replace_range(arg_start..end_pos, chosen);
                        p.input.cursor = arg_start + chosen.len();
                        p.match_idx = 0;
                    }
                } else if !entries.is_empty() {
                    if let Some(p) = self.modals.palette_mut() {
                        let idx = p.match_idx.min(entries.len() - 1);
                        let chosen = &entries[idx];
                        let before_cursor = &p.input.buffer[..pos];
                        let trimmed_start_offset = before_cursor.len()
                            - before_cursor
                                .trim_start_matches([':', '/', ' ', '\t'])
                                .len();
                        let token_before = &before_cursor[trimmed_start_offset..];
                        if !token_before.contains(char::is_whitespace) {
                            if !token_before.eq_ignore_ascii_case(&chosen.name) {
                                p.input
                                    .buffer
                                    .replace_range(trimmed_start_offset..pos, &chosen.name);
                                p.input.cursor = trimmed_start_offset + chosen.name.len();
                                p.match_idx = 0;
                            } else if !p.input.buffer[pos..].starts_with(' ')
                                && !chosen.arg_hint.is_empty()
                            {
                                p.input.buffer.insert(pos, ' ');
                                p.input.cursor = pos + 1;
                                p.match_idx = 0;
                            }
                        }
                    }
                }
            }
            (KeyCode::Up, false, false) | (KeyCode::Char('p' | 'P'), true, false)
                if !shift || key.code != KeyCode::Up =>
            {
                if nav_len > 0 {
                    if let Some(p) = self.modals.palette_mut() {
                        let cur = p.match_idx.min(nav_len - 1);
                        p.match_idx = (cur + nav_len - 1) % nav_len;
                    }
                }
            }
            (KeyCode::Down, false, false) | (KeyCode::Char('n' | 'N'), true, false)
                if !shift || key.code != KeyCode::Down =>
            {
                if nav_len > 0 {
                    if let Some(p) = self.modals.palette_mut() {
                        let cur = p.match_idx.min(nav_len - 1);
                        p.match_idx = (cur + 1) % nav_len;
                    }
                }
            }
            (KeyCode::PageUp, false, false) => {
                if nav_len > 0 {
                    if let Some(p) = self.modals.palette_mut() {
                        p.match_idx = p.match_idx.saturating_sub(10);
                    }
                }
            }
            (KeyCode::PageDown, false, false) => {
                if nav_len > 0 {
                    if let Some(p) = self.modals.palette_mut() {
                        p.match_idx = (p.match_idx + 10).min(nav_len - 1);
                    }
                }
            }
            _ if is_paste_key(key) => {
                self.paste_from_clipboard();
            }
            _ => {
                if let Some(p) = self.modals.palette_mut() {
                    let outcome = apply_edit_key_to(
                        &mut p.input.buffer,
                        &mut p.input.cursor,
                        key,
                        true,
                    );
                    if outcome.text_changed() {
                        p.match_idx = 0;
                    }
                }
            }
        }
    }
}
