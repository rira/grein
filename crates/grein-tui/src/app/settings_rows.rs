use crate::keymap::resolve_provider;

use super::types::{App, AppAction, SidebarMode};

type ChromeToggleRow = (
    &'static str,
    &'static str,
    fn(&grein_core::ChromeVisibilityPrefs) -> bool,
    fn(&mut grein_core::ChromeVisibilityPrefs) -> &mut bool,
);

pub(super) const CHROME_TOGGLE_ROWS: &[ChromeToggleRow] = &[
    (
        "Compact hints",
        "footer",
        |p| p.compact_hints,
        |p| &mut p.compact_hints,
    ),
    (
        "Git branch",
        "footer",
        |p| p.show_git_branch,
        |p| &mut p.show_git_branch,
    ),
    (
        "Provider",
        "footer",
        |p| p.show_provider,
        |p| &mut p.show_provider,
    ),
    ("Mode", "footer", |p| p.show_mode, |p| &mut p.show_mode),
    ("Model", "footer", |p| p.show_model, |p| &mut p.show_model),
    (
        "Effort",
        "footer",
        |p| p.show_effort,
        |p| &mut p.show_effort,
    ),
    (
        "Context usage",
        "footer",
        |p| p.show_context_usage,
        |p| &mut p.show_context_usage,
    ),
    (
        "Subagents",
        "footer",
        |p| p.show_footer_subagents,
        |p| &mut p.show_footer_subagents,
    ),
    (
        "Hide 0 subagents",
        "footer",
        |p| p.hide_zero_subagents,
        |p| &mut p.hide_zero_subagents,
    ),
    (
        "Subagent strip",
        "pane",
        |p| p.show_subagents,
        |p| &mut p.show_subagents,
    ),
    (
        "Project / repo",
        "header",
        |p| p.header_show_project,
        |p| &mut p.header_show_project,
    ),
    (
        "Git branch",
        "header",
        |p| p.header_show_branch,
        |p| &mut p.header_show_branch,
    ),
    (
        "Model / mode",
        "header",
        |p| p.header_show_model_mode,
        |p| &mut p.header_show_model_mode,
    ),
    (
        "Turn completion receipt",
        "transcript",
        |p| p.show_turn_receipts,
        |p| &mut p.show_turn_receipts,
    ),
];

fn checkbox_value(checked: bool, tag: &str) -> String {
    let mark = if checked { "[x]" } else { "[ ]" };
    if tag.is_empty() {
        mark.to_string()
    } else {
        format!("{mark}:{tag}")
    }
}

fn keymap_profile_label(profile: Option<&str>) -> String {
    match profile.map(str::trim) {
        Some(p) if p.eq_ignore_ascii_case("macos") => "macOS".to_string(),
        Some(p) if p.eq_ignore_ascii_case("linux") => "Linux".to_string(),
        _ => format!("Auto ({})", resolve_provider(None).display_name()),
    }
}

fn tool_approval_policy_label(policy: &str) -> &'static str {
    match grein_core::prefs::normalize_tool_approval_policy_lossy(policy) {
        "ask" => "Ask always",
        "auto" => "Auto-approve all",
        _ => "Safe defaults",
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SettingRowId {
    ComposerAutocomplete,
    SidebarWidthMode,
    SidebarFixedWidth,
    SidebarDynamicMinPct,
    SidebarDynamicMaxPct,
    SidebarOverflow,
    KeymapProfile,
    BangInteractiveShell,
    ChromeToggle(usize),
    DesktopNotifications,
    MouseCapture,
    ToolApprovalPolicy,
    StreamStyle,
    DefaultAgentProvider,
    DefaultProfile,
}

pub(crate) fn is_sidebar_stepper_row(row_id: SettingRowId) -> bool {
    matches!(
        row_id,
        SettingRowId::SidebarFixedWidth
            | SettingRowId::SidebarDynamicMinPct
            | SettingRowId::SidebarDynamicMaxPct
    )
}

#[derive(Debug, Clone, Copy)]
enum SidebarStepperOp {
    Cycle,
    Step(i16),
    Reset,
}

pub(crate) fn settings_modal_row_specs(app: &App) -> Vec<(SettingRowId, &'static str, String)> {
    let mut rows = vec![
        (
            SettingRowId::ComposerAutocomplete,
            "Composer autocomplete",
            if app.composer.composer_autocomplete_enabled {
                "on"
            } else {
                "off"
            }
            .to_string(),
        ),
        (
            SettingRowId::SidebarWidthMode,
            "Sidebar width mode",
            match app.ui_prefs.sidebar_layout.mode {
                SidebarMode::Dynamic => format!(
                    "dynamic ({}%..{}%)",
                    app.ui_prefs.sidebar_layout.min_pct, app.ui_prefs.sidebar_layout.max_pct
                ),
                SidebarMode::Fixed => match app.ui_prefs.sidebar_layout.fixed_pct {
                    Some(pct) => format!("fixed ({pct}%)"),
                    None => format!("fixed ({} cols)", app.ui_prefs.sidebar_layout.fixed_cols),
                },
            },
        ),
    ];

    match app.ui_prefs.sidebar_layout.mode {
        SidebarMode::Fixed => {
            let fixed_val = match app.ui_prefs.sidebar_layout.fixed_pct {
                Some(pct) => format!("◀ {pct}% ▶"),
                None => format!("◀ {} cols ▶", app.ui_prefs.sidebar_layout.fixed_cols),
            };
            rows.push((SettingRowId::SidebarFixedWidth, "  Fixed width", fixed_val));
        }
        SidebarMode::Dynamic => {
            rows.push((
                SettingRowId::SidebarDynamicMinPct,
                "  Dynamic min width",
                format!("◀ {}% ▶", app.ui_prefs.sidebar_layout.min_pct),
            ));
            rows.push((
                SettingRowId::SidebarDynamicMaxPct,
                "  Dynamic max width",
                format!("◀ {}% ▶", app.ui_prefs.sidebar_layout.max_pct),
            ));
        }
    }

    rows.extend([
        (
            SettingRowId::SidebarOverflow,
            "Sidebar overflow marquee",
            if app.ui_prefs.sidebar_layout.overflow {
                "on"
            } else {
                "off"
            }
            .to_string(),
        ),
        (
            SettingRowId::KeymapProfile,
            "Keymap profile",
            keymap_profile_label(app.ui_prefs.keymap_profile.as_deref()),
        ),
        (
            SettingRowId::BangInteractiveShell,
            "Interactive shell for ! commands",
            checkbox_value(app.ui_prefs.bang_interactive_shell, ""),
        ),
    ]);

    if let Some(&(label, tag, getter, _)) = CHROME_TOGGLE_ROWS.first() {
        rows.push((
            SettingRowId::ChromeToggle(0),
            label,
            checkbox_value(getter(&app.ui_prefs.chrome_visibility), tag),
        ));
    }
    rows.push((
        SettingRowId::DesktopNotifications,
        "Desktop notifications",
        checkbox_value(app.dopamine.desktop_notifications, ""),
    ));
    rows.push((
        SettingRowId::MouseCapture,
        "Mouse capture",
        checkbox_value(app.ui_prefs.mouse_capture, ""),
    ));
    for (chrome_idx, &(label, tag, getter, _)) in CHROME_TOGGLE_ROWS.iter().enumerate().skip(1) {
        rows.push((
            SettingRowId::ChromeToggle(chrome_idx),
            label,
            checkbox_value(getter(&app.ui_prefs.chrome_visibility), tag),
        ));
    }

    rows.push((
        SettingRowId::ToolApprovalPolicy,
        "Tool approvals",
        tool_approval_policy_label(&app.ui_prefs.tool_approval_policy).to_string(),
    ));
    rows.push((
        SettingRowId::StreamStyle,
        "Streaming style",
        app.ui_prefs.stream_style.label().to_string(),
    ));

    if app.ui_prefs.agent_providers.len() > 1 {
        let current = app
            .ui_prefs
            .agent_providers
            .iter()
            .find(|p| {
                app.ui_prefs
                    .default_agent_provider
                    .as_deref()
                    .is_some_and(|id| p.id == id)
            })
            .or_else(|| app.ui_prefs.agent_providers.iter().find(|p| p.is_default))
            .map(|p| p.display_name.clone())
            .or_else(|| app.ui_prefs.default_agent_provider.clone())
            .unwrap_or_else(|| "none".to_string());
        rows.push((
            SettingRowId::DefaultAgentProvider,
            "Default agent provider",
            current,
        ));
    }

    if app.ui_prefs.profiles.len() > 1 {
        let current = app
            .ui_prefs
            .profiles
            .iter()
            .find(|p| p.name.eq_ignore_ascii_case(&app.ui_prefs.default_profile) || p.is_default)
            .map(|p| p.name.clone())
            .unwrap_or_else(|| app.ui_prefs.default_profile.clone());
        rows.push((SettingRowId::DefaultProfile, "Default profile", current));
    }

    rows
}

pub(crate) fn settings_modal_rows(app: &App) -> Vec<(&'static str, String)> {
    settings_modal_row_specs(app)
        .into_iter()
        .map(|(_, label, value)| (label, value))
        .collect()
}

impl App {
    fn push_sidebar_pct_pref(&mut self, key: &str, value: u16) {
        self.pending_actions.push_back(AppAction::SaveUiPreference {
            key: key.to_string(),
            value: value.to_string(),
        });
    }

    fn finish_sidebar_layout_change(&mut self) {
        self.maybe_queue_terminal_resize();
        self.interaction.status_notice = Some(self.ui_prefs.sidebar_layout.summary());
    }

    fn apply_sidebar_stepper_row(&mut self, row_id: SettingRowId, op: SidebarStepperOp) -> bool {
        match row_id {
            SettingRowId::SidebarFixedWidth => {
                let pct = match op {
                    SidebarStepperOp::Cycle => self.ui_prefs.sidebar_layout.cycle_fixed_pct(),
                    SidebarStepperOp::Step(delta) => {
                        self.ui_prefs.sidebar_layout.step_fixed_pct(delta)
                    }
                    SidebarStepperOp::Reset => self.ui_prefs.sidebar_layout.reset_fixed_pct(),
                };
                self.push_sidebar_pct_pref("sidebar_fixed_pct", pct);
            }
            SettingRowId::SidebarDynamicMinPct => {
                let (min_pct, max_changed) = match op {
                    SidebarStepperOp::Cycle => self.ui_prefs.sidebar_layout.cycle_min_pct(),
                    SidebarStepperOp::Step(delta) => {
                        self.ui_prefs.sidebar_layout.step_min_pct(delta)
                    }
                    SidebarStepperOp::Reset => self.ui_prefs.sidebar_layout.reset_min_pct(),
                };
                self.push_sidebar_pct_pref("sidebar_min_pct", min_pct);
                if max_changed {
                    self.push_sidebar_pct_pref(
                        "sidebar_max_pct",
                        self.ui_prefs.sidebar_layout.max_pct,
                    );
                }
            }
            SettingRowId::SidebarDynamicMaxPct => {
                let (max_pct, min_changed) = match op {
                    SidebarStepperOp::Cycle => self.ui_prefs.sidebar_layout.cycle_max_pct(),
                    SidebarStepperOp::Step(delta) => {
                        self.ui_prefs.sidebar_layout.step_max_pct(delta)
                    }
                    SidebarStepperOp::Reset => self.ui_prefs.sidebar_layout.reset_max_pct(),
                };
                self.push_sidebar_pct_pref("sidebar_max_pct", max_pct);
                if min_changed {
                    self.push_sidebar_pct_pref(
                        "sidebar_min_pct",
                        self.ui_prefs.sidebar_layout.min_pct,
                    );
                }
            }
            _ => return false,
        }
        self.finish_sidebar_layout_change();
        true
    }

    pub(crate) fn adjust_setting_at(&mut self, idx: usize, delta: i16) -> bool {
        let Some(row_id) = settings_modal_row_specs(self)
            .get(idx)
            .map(|(id, _, _)| *id)
        else {
            return false;
        };
        self.apply_sidebar_stepper_row(row_id, SidebarStepperOp::Step(delta))
    }

    pub(crate) fn reset_setting_at(&mut self, idx: usize) -> bool {
        let Some(row_id) = settings_modal_row_specs(self)
            .get(idx)
            .map(|(id, _, _)| *id)
        else {
            return false;
        };
        self.apply_sidebar_stepper_row(row_id, SidebarStepperOp::Reset)
    }

    pub(crate) fn toggle_setting_at(&mut self, idx: usize) {
        let Some(row_id) = settings_modal_row_specs(self)
            .get(idx)
            .map(|(id, _, _)| *id)
        else {
            return;
        };
        self.toggle_setting_by_id(row_id);
    }

    pub(crate) fn toggle_setting_by_id(&mut self, row_id: SettingRowId) {
        if self.apply_sidebar_stepper_row(row_id, SidebarStepperOp::Cycle) {
            return;
        }
        match row_id {
            SettingRowId::SidebarFixedWidth
            | SettingRowId::SidebarDynamicMinPct
            | SettingRowId::SidebarDynamicMaxPct => {}
            SettingRowId::ComposerAutocomplete => {
                let next = !self.composer.composer_autocomplete_enabled;
                self.composer.composer_autocomplete_enabled = next;
                if next {
                    self.composer.composer_completion_dismissed = false;
                    self.sync_composer_completion();
                } else {
                    self.composer.composer_completion = None;
                }
                let val = if next { "on" } else { "off" };
                self.pending_actions.push_back(AppAction::SaveUiPreference {
                    key: "composer_autocomplete".to_string(),
                    value: val.to_string(),
                });
                self.interaction.status_notice = Some(format!("Composer autocomplete: {val}"));
            }
            SettingRowId::SidebarWidthMode => {
                let next_mode = match self.ui_prefs.sidebar_layout.mode {
                    SidebarMode::Dynamic => SidebarMode::Fixed,
                    SidebarMode::Fixed => SidebarMode::Dynamic,
                };
                self.ui_prefs.sidebar_layout.mode = next_mode;
                let val = match next_mode {
                    SidebarMode::Dynamic => "dynamic",
                    SidebarMode::Fixed => "fixed",
                };
                self.pending_actions.push_back(AppAction::SaveUiPreference {
                    key: "sidebar_mode".to_string(),
                    value: val.to_string(),
                });
                let max_idx = settings_modal_row_specs(self).len().saturating_sub(1);
                if let Some(picker) = self.modals.settings_mut() {
                    picker.settings_selected = picker.settings_selected.min(max_idx);
                }
                self.finish_sidebar_layout_change();
            }
            SettingRowId::SidebarOverflow => {
                let next = !self.ui_prefs.sidebar_layout.overflow;
                self.ui_prefs.sidebar_layout.overflow = next;
                let val = if next { "on" } else { "off" };
                self.pending_actions.push_back(AppAction::SaveUiPreference {
                    key: "sidebar_overflow".to_string(),
                    value: val.to_string(),
                });
                self.finish_sidebar_layout_change();
            }
            SettingRowId::KeymapProfile => {
                let next_profile = match self.ui_prefs.keymap_profile.as_deref() {
                    None => Some("macos".to_string()),
                    Some("macos") => Some("linux".to_string()),
                    _ => None,
                };
                self.ui_prefs.keymap_profile = next_profile.clone();
                let provider = resolve_provider(self.ui_prefs.keymap_profile.as_deref());
                self.ui_prefs.keymap = self
                    .ui_prefs
                    .keymap
                    .with_provider_preserving_custom(&*provider);
                self.pending_actions
                    .push_back(AppAction::SaveKeymapProfile {
                        profile: next_profile,
                    });
                self.interaction.status_notice = Some(format!(
                    "Keymap profile: {}",
                    keymap_profile_label(self.ui_prefs.keymap_profile.as_deref())
                ));
            }
            SettingRowId::BangInteractiveShell => {
                self.ui_prefs.bang_interactive_shell = !self.ui_prefs.bang_interactive_shell;
                self.pending_actions
                    .push_back(AppAction::SaveBangInteractiveShell {
                        interactive: self.ui_prefs.bang_interactive_shell,
                    });
                let state_label = if self.ui_prefs.bang_interactive_shell {
                    "on"
                } else {
                    "off"
                };
                self.interaction.status_notice =
                    Some(format!("Interactive shell for ! commands: {state_label}"));
            }
            SettingRowId::DesktopNotifications => {
                self.dopamine.desktop_notifications = !self.dopamine.desktop_notifications;
                let val = if self.dopamine.desktop_notifications {
                    "true"
                } else {
                    "false"
                };
                self.pending_actions.push_back(AppAction::SaveUiPreference {
                    key: "desktop_notifications".to_string(),
                    value: val.to_string(),
                });
                let state_label = if self.dopamine.desktop_notifications {
                    "on"
                } else {
                    "off"
                };
                self.interaction.status_notice =
                    Some(format!("Desktop notifications: {state_label}"));
            }
            SettingRowId::MouseCapture => {
                let next = !self.ui_prefs.mouse_capture;
                self.set_mouse_capture_enabled(next);
            }
            SettingRowId::ChromeToggle(chrome_idx) => {
                let Some(&(label, tag, _, slot)) = CHROME_TOGGLE_ROWS.get(chrome_idx) else {
                    return;
                };
                let field = slot(&mut self.ui_prefs.chrome_visibility);
                *field = !*field;
                let enabled = *field;
                self.pending_actions
                    .push_back(AppAction::SaveChromeVisibility {
                        prefs: self.ui_prefs.chrome_visibility.clone(),
                    });
                let state_label = if enabled { "shown" } else { "hidden" };
                self.interaction.status_notice = Some(format!("{tag} · {label}: {state_label}"));
            }
            SettingRowId::ToolApprovalPolicy => {
                let next = match grein_core::prefs::normalize_tool_approval_policy_lossy(
                    &self.ui_prefs.tool_approval_policy,
                ) {
                    "safe" => "ask",
                    "ask" => "auto",
                    _ => "safe",
                };
                self.ui_prefs.tool_approval_policy = next.to_string();
                self.pending_actions.push_back(AppAction::SaveUiPreference {
                    key: "tool_approval_policy".to_string(),
                    value: next.to_string(),
                });
                self.interaction.status_notice = Some(format!(
                    "Tool approvals: {}",
                    tool_approval_policy_label(next)
                ));
            }
            SettingRowId::StreamStyle => {
                let next = self.ui_prefs.stream_style.next();
                self.ui_prefs.stream_style = next;
                if next == crate::app::StreamStyle::Instant {
                    super::transcript_helpers::flush_all_stream_reveal(self);
                }
                self.pending_actions.push_back(AppAction::SaveUiPreference {
                    key: "stream_style".to_string(),
                    value: next.as_str().to_string(),
                });
                self.interaction.status_notice = Some(format!("Streaming style: {}", next.label()));
            }
            SettingRowId::DefaultAgentProvider => {
                if self.ui_prefs.agent_providers.len() <= 1 {
                    return;
                }
                let available: Vec<(String, String, bool)> = self
                    .ui_prefs
                    .agent_providers
                    .iter()
                    .filter(|p| p.available)
                    .map(|p| (p.id.clone(), p.display_name.clone(), p.is_default))
                    .collect();
                if available.is_empty() {
                    self.interaction.status_notice =
                        Some("No available agent providers on PATH".to_string());
                    return;
                }
                let current_pos = available.iter().position(|(id, _, is_def)| {
                    self.ui_prefs
                        .default_agent_provider
                        .as_deref()
                        .map_or(*is_def, |pref| pref == id)
                });
                let next_pos = current_pos.map(|i| (i + 1) % available.len()).unwrap_or(0);
                let (id, name, _) = available[next_pos].clone();
                self.ui_prefs.default_agent_provider = Some(id.clone());
                for p in &mut self.ui_prefs.agent_providers {
                    p.is_default = p.id == id;
                }
                self.interaction.status_notice = Some(format!("Default agent provider: {name}"));
                self.pending_actions
                    .push_back(AppAction::SaveDefaultAgentProvider { provider: id });
            }
            SettingRowId::DefaultProfile => {
                if self.ui_prefs.profiles.len() <= 1 {
                    return;
                }
                let current_pos = self.ui_prefs.profiles.iter().position(|p| {
                    p.name.eq_ignore_ascii_case(&self.ui_prefs.default_profile) || p.is_default
                });
                let next_pos = current_pos
                    .map(|i| (i + 1) % self.ui_prefs.profiles.len())
                    .unwrap_or(0);
                let name = self.ui_prefs.profiles[next_pos].name.clone();
                self.apply_local_default_profile(&name);
            }
        }
    }
}
