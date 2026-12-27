use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use grein_core::{RaceStatus, RacerSpec};

use crate::ui::apply_edit_key_to;

use super::editing::{clamp_char_boundary, is_paste_key};
use super::render_cache::StatusNoticeKind;
use super::types::{App, AppAction, OverlayModal};

const MIN_RACE_SLOTS: usize = 2;
const MAX_RACE_SLOTS: usize = 3;
const EFFORT_CYCLE: &[Option<&str>] = &[None, Some("low"), Some("medium"), Some("high")];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RaceSlotDraft {
    pub provider_id: String,
    pub model_override: Option<String>,
    pub effort_override: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RaceLaunchModalState {
    pub parent_thread_id: String,
    pub parent_title: String,
    pub slots: Vec<RaceSlotDraft>,
    pub prompt: String,
    pub cursor: usize,
    pub focus_row: usize,
}

impl RaceLaunchModalState {
    pub fn clamp_cursor(&mut self) {
        self.cursor = clamp_char_boundary(&self.prompt, self.cursor);
    }

    pub fn add_slot(&mut self, provider_id: String) -> bool {
        if self.slots.len() >= MAX_RACE_SLOTS {
            return false;
        }
        self.slots.push(RaceSlotDraft {
            provider_id,
            model_override: None,
            effort_override: None,
        });
        self.focus_row = self.focus_row.min(self.slots.len());
        true
    }

    pub fn remove_slot(&mut self, idx: usize) -> bool {
        if self.slots.len() <= MIN_RACE_SLOTS || idx >= self.slots.len() {
            return false;
        }
        self.slots.remove(idx);
        self.focus_row = self.focus_row.min(self.slots.len());
        true
    }

    pub fn cycle_slot_provider(&mut self, slot_idx: usize, providers: &[String], forward: bool) {
        let Some(slot) = self.slots.get_mut(slot_idx) else {
            return;
        };
        if providers.is_empty() {
            return;
        }
        let next = match providers
            .iter()
            .position(|p| p.eq_ignore_ascii_case(&slot.provider_id))
        {
            Some(idx) if forward => (idx + 1) % providers.len(),
            Some(idx) => (idx + providers.len() - 1) % providers.len(),
            None => 0,
        };
        slot.provider_id = providers[next].clone();
        slot.model_override = None;
    }

    pub fn cycle_slot_effort(&mut self, slot_idx: usize) {
        let Some(slot) = self.slots.get_mut(slot_idx) else {
            return;
        };
        let cur = EFFORT_CYCLE
            .iter()
            .position(|e| e.map(str::to_string) == slot.effort_override)
            .unwrap_or(0);
        slot.effort_override = EFFORT_CYCLE[(cur + 1) % EFFORT_CYCLE.len()].map(str::to_string);
    }

    pub fn cycle_slot_model(&mut self, slot_idx: usize, models: &[String]) {
        let Some(slot) = self.slots.get_mut(slot_idx) else {
            return;
        };
        if models.is_empty() {
            slot.model_override = None;
            return;
        }
        slot.model_override = match slot.model_override.as_deref() {
            None => Some(models[0].clone()),
            Some(cur) => models
                .iter()
                .position(|m| m.eq_ignore_ascii_case(cur))
                .and_then(|idx| models.get(idx + 1).cloned()),
        };
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RaceCommand {
    ToggleOrOpen,
    Open,
    Close,
    Cancel,
    Launch {
        providers: Option<Vec<String>>,
        prompt: String,
    },
}

pub(crate) fn parse_race_command_args(rest: &str) -> Result<RaceCommand, &'static str> {
    let trimmed = rest.trim();
    if trimmed.is_empty() {
        return Ok(RaceCommand::ToggleOrOpen);
    }
    let mut parts = trimmed.splitn(2, char::is_whitespace);
    let head = parts.next().unwrap_or("");
    let tail = parts.next().unwrap_or("").trim();
    match head.to_ascii_lowercase().as_str() {
        "open" if tail.is_empty() => return Ok(RaceCommand::Open),
        "close" | "off" | "exit" if tail.is_empty() => return Ok(RaceCommand::Close),
        "cancel" if tail.is_empty() => return Ok(RaceCommand::Cancel),
        "open" | "close" | "off" | "exit" | "cancel" => {
            return Err("Usage: /:race [open|new|close|cancel|--providers p1,p2[,p3]] [prompt]");
        }
        _ => {}
    }
    let body = if head.eq_ignore_ascii_case("new") {
        tail
    } else {
        trimmed
    };
    if body.is_empty() {
        return Ok(RaceCommand::Launch {
            providers: None,
            prompt: String::new(),
        });
    }
    if body == "--providers" {
        return Err("Usage: /:race --providers p1,p2[,p3] [prompt]");
    }
    let arg_rest = body.strip_prefix("--providers").and_then(|after| {
        after.strip_prefix('=').or_else(|| {
            after
                .starts_with(char::is_whitespace)
                .then(|| after.trim_start())
        })
    });
    let (raw_providers, prompt) = match arg_rest {
        Some(spec_and_rem) => {
            let mut split = spec_and_rem.splitn(2, char::is_whitespace);
            (
                Some(split.next().unwrap_or("").trim()),
                split.next().unwrap_or("").trim().to_string(),
            )
        }
        None => (None, body.to_string()),
    };
    let providers = match raw_providers {
        Some(spec) => {
            let list: Vec<String> = spec
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect();
            if !(MIN_RACE_SLOTS..=MAX_RACE_SLOTS).contains(&list.len()) {
                return Err(
                    "Specify 2 or 3 comma-separated providers (e.g. --providers claude,codex)",
                );
            }
            Some(list)
        }
        None => None,
    };
    Ok(RaceCommand::Launch { providers, prompt })
}

impl App {
    pub(crate) fn race_provider_pool(&self, parent_thread_id: &str) -> Vec<String> {
        let mut pool: Vec<String> = self
            .ui_prefs
            .agent_providers
            .iter()
            .filter(|p| p.available)
            .map(|p| p.id.clone())
            .collect();
        if pool.is_empty() {
            pool = self
                .ui_prefs
                .agent_providers
                .iter()
                .map(|p| p.id.clone())
                .collect();
        }
        if pool.is_empty() {
            let fallback = self
                .thread_store
                .thread_meta
                .get(parent_thread_id)
                .and_then(|m| m.agent_provider.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .or_else(|| self.ui_prefs.default_agent_provider.clone())
                .unwrap_or_else(|| "default".to_string());
            pool.push(fallback);
        }
        pool
    }

    fn resolve_provider_list(&self, requested: Vec<String>) -> Result<Vec<String>, String> {
        if self.ui_prefs.agent_providers.is_empty() {
            return Ok(requested);
        }
        let mut resolved = Vec::with_capacity(requested.len());
        for raw in requested {
            let Some(provider) = self.ui_prefs.agent_providers.iter().find(|p| {
                p.id.eq_ignore_ascii_case(&raw)
                    || p.plugin_id.eq_ignore_ascii_case(&raw)
                    || p.display_name.eq_ignore_ascii_case(&raw)
            }) else {
                return Err(format!("Unknown agent provider '{raw}'"));
            };
            if !provider.available {
                return Err(super::agent_picker::unavailable_provider_notice(provider));
            }
            resolved.push(provider.id.clone());
        }
        Ok(resolved)
    }

    fn default_race_slots(&self, parent_thread_id: &str) -> Vec<RaceSlotDraft> {
        let pool = self.race_provider_pool(parent_thread_id);
        let first = self
            .thread_store
            .thread_meta
            .get(parent_thread_id)
            .and_then(|m| m.agent_provider.as_deref())
            .and_then(|id| pool.iter().find(|p| p.eq_ignore_ascii_case(id)))
            .cloned()
            .or_else(|| pool.first().cloned())
            .unwrap_or_else(|| "default".to_string());
        let second = pool
            .iter()
            .find(|p| !p.eq_ignore_ascii_case(&first))
            .cloned()
            .unwrap_or_else(|| first.clone());
        [first, second]
            .into_iter()
            .map(|provider_id| RaceSlotDraft {
                provider_id,
                model_override: None,
                effort_override: None,
            })
            .collect()
    }

    fn cached_model_choices_for_thread(&self, thread_id: &str) -> Vec<String> {
        self.thread_store
            .thread_config_options
            .get(thread_id)
            .and_then(|opts| super::pickers::find_config_option(opts, "model"))
            .map(|opt| opt.options.iter().map(|c| c.value.clone()).collect())
            .unwrap_or_default()
    }

    pub fn open_race_launch_modal(
        &mut self,
        explicit_providers: Option<Vec<String>>,
        initial_prompt: Option<String>,
    ) {
        let parent_thread_id = self.selected_or_active_thread_id();
        if parent_thread_id.is_empty()
            || self.is_group_thread(&parent_thread_id)
            || self.is_terminal_thread(&parent_thread_id)
        {
            self.set_typed_notice(
                StatusNoticeKind::Warning,
                "Select an agent thread before starting a fork-and-race",
                None,
            );
            return;
        }
        let slots = match explicit_providers {
            Some(list) => match self.resolve_provider_list(list) {
                Ok(resolved) => resolved
                    .into_iter()
                    .map(|provider_id| RaceSlotDraft {
                        provider_id,
                        model_override: None,
                        effort_override: None,
                    })
                    .collect(),
                Err(err) => {
                    self.set_error_notice(err);
                    return;
                }
            },
            None => self.default_race_slots(&parent_thread_id),
        };
        let parent_title = self.display_title_for(&parent_thread_id, &parent_thread_id);
        let prompt = initial_prompt.unwrap_or_default();
        let cursor = prompt.len();
        let focus_row = slots.len();
        self.prepare_for_modal();
        self.modals.active = Some(OverlayModal::RaceLaunch(RaceLaunchModalState {
            parent_thread_id,
            parent_title,
            slots,
            prompt,
            cursor,
            focus_row,
        }));
    }

    pub fn execute_race_command(&mut self, rest: &str, _from_palette: bool) {
        let parsed = match parse_race_command_args(rest) {
            Ok(cmd) => cmd,
            Err(usage) => {
                self.set_error_notice(usage);
                return;
            }
        };
        match parsed {
            RaceCommand::ToggleOrOpen => {
                if self.is_race_scorecard_visible() {
                    self.exit_race_scorecard();
                    self.sync_focus_out();
                } else if !self.interaction.races.is_empty() {
                    self.open_race_scorecard(None);
                } else {
                    self.open_race_launch_modal(None, None);
                }
            }
            RaceCommand::Open => self.open_race_scorecard(None),
            RaceCommand::Close => {
                if self.is_race_scorecard_visible() {
                    self.exit_race_scorecard();
                    self.sync_focus_out();
                }
            }
            RaceCommand::Cancel => {
                let is_active = |r: &&grein_core::RaceSnapshot| {
                    matches!(r.status, RaceStatus::Running | RaceStatus::Ready)
                };
                let target_id = self
                    .interaction
                    .race_scorecard
                    .as_ref()
                    .and_then(|s| self.interaction.races.iter().find(|r| r.id == s.race_id))
                    .filter(is_active)
                    .or_else(|| self.interaction.races.iter().find(is_active))
                    .map(|r| r.id);
                if let Some(race_id) = target_id {
                    self.pending_actions
                        .push_back(AppAction::CancelRace { race_id });
                    self.set_typed_notice(StatusNoticeKind::Info, "Cancelling race...", None);
                } else {
                    self.set_typed_notice(StatusNoticeKind::Info, "No active race to cancel", None);
                }
            }
            RaceCommand::Launch { providers, prompt } => {
                let Some(prov_list) = providers.as_ref().filter(|_| !prompt.trim().is_empty())
                else {
                    let init_prompt = (!prompt.is_empty()).then_some(prompt);
                    self.open_race_launch_modal(providers, init_prompt);
                    return;
                };
                let parent_thread_id = self.selected_or_active_thread_id();
                if parent_thread_id.is_empty()
                    || self.is_group_thread(&parent_thread_id)
                    || self.is_terminal_thread(&parent_thread_id)
                {
                    self.set_typed_notice(
                        StatusNoticeKind::Warning,
                        "Select an agent thread before starting a fork-and-race",
                        None,
                    );
                    return;
                }
                match self.resolve_provider_list(prov_list.clone()) {
                    Ok(resolved) => {
                        let racers = resolved
                            .into_iter()
                            .map(|id| RacerSpec {
                                provider_id: Some(id),
                                model_override: None,
                                effort_override: None,
                                label: None,
                            })
                            .collect();
                        self.pending_actions.push_back(AppAction::StartRace {
                            parent_thread_id,
                            prompt,
                            racers,
                        });
                        self.set_typed_notice(
                            StatusNoticeKind::Info,
                            "Starting fork-and-race...",
                            None,
                        );
                    }
                    Err(err) => self.set_error_notice(err),
                }
            }
        }
    }

    pub fn submit_race_launch_modal(&mut self) -> bool {
        let Some(modal) = self.modals.race_launch() else {
            return false;
        };
        if modal.prompt.trim().is_empty() {
            if let Some(m) = self.modals.race_launch_mut() {
                m.focus_row = m.slots.len();
            }
            self.set_typed_notice(
                StatusNoticeKind::Warning,
                "Enter a prompt to launch the race",
                None,
            );
            return false;
        }
        let Some(OverlayModal::RaceLaunch(modal)) = self.modals.active.take() else {
            return false;
        };
        let racers = modal
            .slots
            .into_iter()
            .enumerate()
            .map(|(idx, slot)| RacerSpec {
                provider_id: Some(slot.provider_id),
                model_override: slot.model_override,
                effort_override: slot.effort_override,
                label: Some(format!("R{}", idx + 1)),
            })
            .collect();
        self.pending_actions.push_back(AppAction::StartRace {
            parent_thread_id: modal.parent_thread_id,
            prompt: modal.prompt,
            racers,
        });
        self.set_typed_notice(StatusNoticeKind::Info, "Starting fork-and-race...", None);
        true
    }

    pub(super) fn handle_key_race_launch_modal(&mut self, key: KeyEvent) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);
        let no_ctrl_alt = !ctrl && !alt;
        let Some((parent_tid, slot_count, focus_row)) = self
            .modals
            .race_launch()
            .map(|m| (m.parent_thread_id.clone(), m.slots.len(), m.focus_row))
        else {
            return;
        };

        if (key.code == KeyCode::Esc && no_ctrl_alt)
            || (matches!(key.code, KeyCode::Char('c' | 'C')) && ctrl && !alt)
        {
            self.modals.active = None;
            self.set_typed_notice(StatusNoticeKind::Info, "Race launch cancelled", None);
            return;
        }
        if key.code == KeyCode::Enter && no_ctrl_alt && !shift {
            self.submit_race_launch_modal();
            return;
        }
        if key.code == KeyCode::Tab && no_ctrl_alt && !shift {
            if let Some(m) = self.modals.race_launch_mut() {
                m.focus_row = (m.focus_row + 1) % (m.slots.len() + 1);
            }
            return;
        }
        if (key.code == KeyCode::BackTab || (key.code == KeyCode::Tab && shift)) && no_ctrl_alt {
            if let Some(m) = self.modals.race_launch_mut() {
                let total = m.slots.len() + 1;
                m.focus_row = (m.focus_row + total - 1) % total;
            }
            return;
        }

        if focus_row < slot_count {
            match (key.code, ctrl, alt, shift) {
                (KeyCode::Up, false, false, false) | (KeyCode::Char('k'), false, false, false) => {
                    if let Some(m) = self.modals.race_launch_mut() {
                        m.focus_row = m.focus_row.saturating_sub(1);
                    }
                }
                (KeyCode::Down, false, false, false)
                | (KeyCode::Char('j'), false, false, false) => {
                    if let Some(m) = self.modals.race_launch_mut() {
                        m.focus_row = (m.focus_row + 1).min(m.slots.len());
                    }
                }
                (KeyCode::Left, false, false, false)
                | (KeyCode::Char('h'), false, false, false) => {
                    let pool = self.race_provider_pool(&parent_tid);
                    if let Some(m) = self.modals.race_launch_mut() {
                        m.cycle_slot_provider(focus_row, &pool, false);
                    }
                }
                (KeyCode::Right, false, false, false)
                | (KeyCode::Char('l' | ' '), false, false, false) => {
                    let pool = self.race_provider_pool(&parent_tid);
                    if let Some(m) = self.modals.race_launch_mut() {
                        m.cycle_slot_provider(focus_row, &pool, true);
                    }
                }
                (KeyCode::Char('m'), false, false, false) => {
                    let models = self.cached_model_choices_for_thread(&parent_tid);
                    if let Some(m) = self.modals.race_launch_mut() {
                        m.cycle_slot_model(focus_row, &models);
                    }
                }
                (KeyCode::Char('e'), false, false, false) => {
                    if let Some(m) = self.modals.race_launch_mut() {
                        m.cycle_slot_effort(focus_row);
                    }
                }
                (KeyCode::Char('+' | '='), false, false, _) => {
                    let pool = self.race_provider_pool(&parent_tid);
                    let next_prov = pool
                        .get(slot_count % pool.len())
                        .cloned()
                        .unwrap_or_else(|| "default".to_string());
                    if let Some(m) = self.modals.race_launch_mut() {
                        let _ = m.add_slot(next_prov);
                    }
                }
                (KeyCode::Char('-' | '_'), false, false, _)
                | (KeyCode::Backspace | KeyCode::Delete, false, false, false) => {
                    if let Some(m) = self.modals.race_launch_mut() {
                        let _ = m.remove_slot(focus_row);
                    }
                }
                _ => {}
            }
            return;
        }

        match (key.code, ctrl, alt, shift) {
            (KeyCode::Up, false, false, false) | (KeyCode::Char('p' | 'P'), true, false, _) => {
                if let Some(m) = self.modals.race_launch_mut() {
                    m.focus_row = m.slots.len().saturating_sub(1);
                }
            }
            (KeyCode::Char('n' | 'N'), true, false, _) => {
                if let Some(m) = self.modals.race_launch_mut() {
                    m.focus_row = 0;
                }
            }
            _ if is_paste_key(key) => {
                let _ = self.paste_from_clipboard();
            }
            _ => {
                if let Some(m) = self.modals.race_launch_mut() {
                    let _ = apply_edit_key_to(&mut m.prompt, &mut m.cursor, key, true);
                    m.clamp_cursor();
                }
            }
        }
    }
}
