use std::str::FromStr;

use crate::keymap::{resolve_provider, BindableAction, KeymapPreset};
use crate::split::SplitDirection;

use super::transcript_ops::{CopyMode, TranscriptScroll};
use super::types::{App, AppAction, FocusedPane, SidebarMode};

impl App {
    pub(crate) fn execute_bindable_action(&mut self, action: BindableAction) {
        match action {
            BindableAction::EnterManageMode => {
                if self.interaction.focused_pane == FocusedPane::Tree {
                    self.toggle_composer_tree_focus();
                } else {
                    self.focus_tree();
                    if self.worktree_panel.sidebar_view == super::types::SidebarView::Worktrees {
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
                if self.worktree_panel.sidebar_view == super::types::SidebarView::Worktrees
                    && self.interaction.focused_pane == FocusedPane::Tree
                {
                    self.worktree_panel.worktree_diff_scroll = self.worktree_panel.worktree_diff_scroll.saturating_sub(10);
                } else if self.is_control_tower_visible()
                    && (!self.split.is_split()
                        || self.interaction.focused_pane == FocusedPane::Tree
                        || self.split.is_stage_focused())
                {
                    self.scroll_control_tower_up(10);
                } else if self.is_race_scorecard_visible()
                    && (!self.split.is_split()
                        || self.interaction.focused_pane == FocusedPane::Tree
                        || self.split.is_stage_focused())
                {
                    self.scroll_race_scorecard_up(10);
                } else if self.is_snapshots_visible()
                    && (!self.split.is_split()
                        || self.interaction.focused_pane == FocusedPane::Tree
                        || self.split.is_stage_focused())
                {
                    self.scroll_snapshots_timeline_up(10);
                } else if self.is_trace_inspector_visible()
                    && (!self.split.is_split()
                        || self.interaction.focused_pane == FocusedPane::Tree
                        || self.split.is_stage_focused())
                {
                    self.scroll_trace_inspector_up(10);
                } else if self.is_subagent_inspector_visible()
                    && (!self.split.is_split()
                        || self.interaction.focused_pane == FocusedPane::Tree
                        || self.split.is_stage_focused())
                {
                    self.scroll_subagent_inspector_up(10);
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
                if self.worktree_panel.sidebar_view == super::types::SidebarView::Worktrees
                    && self.interaction.focused_pane == FocusedPane::Tree
                {
                    self.worktree_panel.worktree_diff_scroll = self
                        .worktree_panel.worktree_diff_scroll
                        .saturating_add(10)
                        .min(self.worktree_panel.worktree_diff_max_scroll);
                } else if self.is_control_tower_visible()
                    && (!self.split.is_split()
                        || self.interaction.focused_pane == FocusedPane::Tree
                        || self.split.is_stage_focused())
                {
                    self.scroll_control_tower_down(10);
                } else if self.is_race_scorecard_visible()
                    && (!self.split.is_split()
                        || self.interaction.focused_pane == FocusedPane::Tree
                        || self.split.is_stage_focused())
                {
                    self.scroll_race_scorecard_down(10);
                } else if self.is_snapshots_visible()
                    && (!self.split.is_split()
                        || self.interaction.focused_pane == FocusedPane::Tree
                        || self.split.is_stage_focused())
                {
                    self.scroll_snapshots_timeline_down(10);
                } else if self.is_trace_inspector_visible()
                    && (!self.split.is_split()
                        || self.interaction.focused_pane == FocusedPane::Tree
                        || self.split.is_stage_focused())
                {
                    self.scroll_trace_inspector_down(10);
                } else if self.is_subagent_inspector_visible()
                    && (!self.split.is_split()
                        || self.interaction.focused_pane == FocusedPane::Tree
                        || self.split.is_stage_focused())
                {
                    self.scroll_subagent_inspector_down(10);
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
                self.interaction.status_notice = None;
                self.pending_actions.push_back(AppAction::CreateRoot {
                    title: None,
                    cwd: None,
                });
            }
            BindableAction::NewTerminal => {
                if self.interaction.focused_pane == FocusedPane::Tree
                    && self.worktree_panel.sidebar_view == super::types::SidebarView::Worktrees
                {
                    if let Some(entry) = self.selected_worktree_entry() {
                        self.dispatch_create_terminal(
                            Some(self.thread_store.active_thread_id.clone()),
                            Some(entry.path),
                        );
                        self.worktree_panel.sidebar_view = super::types::SidebarView::Grein;
                        return;
                    }
                }
                if self.guard_virtual_subagent_mutation() {
                    return;
                }
                let parent_id = self.selected_or_active_thread_id();
                let parent = (!parent_id.is_empty()).then_some(parent_id);
                self.dispatch_create_terminal(parent, None);
            }
            BindableAction::NewRootTerminal => {
                let cwd = if self.interaction.focused_pane == FocusedPane::Tree
                    && self.worktree_panel.sidebar_view == super::types::SidebarView::Worktrees
                {
                    self.selected_worktree_entry().map(|entry| {
                        self.worktree_panel.sidebar_view = super::types::SidebarView::Grein;
                        entry.path
                    })
                } else {
                    None
                };
                self.dispatch_create_terminal(None, cwd);
            }
            BindableAction::ForkThread => {
                if self.guard_virtual_subagent_mutation() {
                    return;
                }
                let source_thread_id = self.selected_or_active_thread_id();
                self.interaction.status_notice = None;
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
                if self.guard_virtual_subagent_mutation() {
                    return;
                }
                let thread_id = self.selected_or_active_thread_id();
                if self.is_group_thread(&thread_id) {
                    self.interaction.status_notice = Some("Group folders do not use worktrees".to_string());
                } else {
                    self.interaction.status_notice = Some("Allocating worktree...".to_string());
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
            BindableAction::ToggleTrace => {
                self.reset_stage_overlays();
                self.toggle_trace_inspector();
            }
            BindableAction::ToggleTower => {
                self.toggle_control_tower();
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

    pub(super) fn execute_sidebar_layout_command(&mut self, rest: &str) {
        let tokens: Vec<&str> = rest.split_whitespace().collect();
        if tokens.is_empty() {
            self.interaction.status_notice = Some(self.ui_prefs.sidebar_layout.summary());
            return;
        }
        let first = tokens[0].to_ascii_lowercase();
        match first.as_str() {
            "dynamic" | "auto" => {
                self.ui_prefs.sidebar_layout.mode = SidebarMode::Dynamic;
                self.pending_actions.push_back(AppAction::SaveUiPreference {
                    key: "sidebar_mode".to_string(),
                    value: "dynamic".to_string(),
                });
                if let Some(min_tok) = tokens.get(1) {
                    if let Ok(v) = min_tok.trim_end_matches('%').parse::<u16>() {
                        let clamped = v.clamp(
                            *super::ui_prefs::SIDEBAR_MIN_PCT_RANGE.start(),
                            *super::ui_prefs::SIDEBAR_MIN_PCT_RANGE.end(),
                        );
                        self.ui_prefs.sidebar_layout.min_pct = clamped;
                        if self.ui_prefs.sidebar_layout.max_pct < clamped {
                            self.ui_prefs.sidebar_layout.max_pct = clamped;
                            self.pending_actions.push_back(AppAction::SaveUiPreference {
                                key: "sidebar_max_pct".to_string(),
                                value: self.ui_prefs.sidebar_layout.max_pct.to_string(),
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
                        let clamped = v.clamp(
                            self.ui_prefs.sidebar_layout.min_pct,
                            *super::ui_prefs::SIDEBAR_MAX_PCT_RANGE.end(),
                        );
                        self.ui_prefs.sidebar_layout.max_pct = clamped;
                        self.pending_actions.push_back(AppAction::SaveUiPreference {
                            key: "sidebar_max_pct".to_string(),
                            value: clamped.to_string(),
                        });
                    }
                }
            }
            "fixed" => {
                self.ui_prefs.sidebar_layout.mode = SidebarMode::Fixed;
                self.pending_actions.push_back(AppAction::SaveUiPreference {
                    key: "sidebar_mode".to_string(),
                    value: "fixed".to_string(),
                });
                if let Some(val_tok) = tokens.get(1) {
                    if let Some(pct_str) = val_tok.strip_suffix('%') {
                        if let Ok(v) = pct_str.parse::<u16>() {
                            let clamped = v.clamp(
                                *super::ui_prefs::SIDEBAR_FIXED_PCT_RANGE.start(),
                                *super::ui_prefs::SIDEBAR_FIXED_PCT_RANGE.end(),
                            );
                            self.ui_prefs.sidebar_layout.fixed_pct = Some(clamped);
                            self.pending_actions.push_back(AppAction::SaveUiPreference {
                                key: "sidebar_fixed_pct".to_string(),
                                value: clamped.to_string(),
                            });
                        }
                    } else if let Ok(v) = val_tok.parse::<u16>() {
                        let clamped = v.clamp(
                            *super::ui_prefs::SIDEBAR_FIXED_COLS_RANGE.start(),
                            *super::ui_prefs::SIDEBAR_FIXED_COLS_RANGE.end(),
                        );
                        self.ui_prefs.sidebar_layout.fixed_cols = clamped;
                        self.ui_prefs.sidebar_layout.fixed_pct = None;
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
                        let clamped = v.clamp(
                            *super::ui_prefs::SIDEBAR_MIN_PCT_RANGE.start(),
                            *super::ui_prefs::SIDEBAR_MIN_PCT_RANGE.end(),
                        );
                        self.ui_prefs.sidebar_layout.min_pct = clamped;
                        self.pending_actions.push_back(AppAction::SaveUiPreference {
                            key: "sidebar_min_pct".to_string(),
                            value: clamped.to_string(),
                        });
                        if self.ui_prefs.sidebar_layout.max_pct < clamped {
                            self.ui_prefs.sidebar_layout.max_pct = clamped;
                            self.pending_actions.push_back(AppAction::SaveUiPreference {
                                key: "sidebar_max_pct".to_string(),
                                value: clamped.to_string(),
                            });
                        }
                    } else {
                        self.interaction.status_notice = Some("Usage: :sidebar min <10..50%>".to_string());
                        return;
                    }
                } else {
                    self.interaction.status_notice = Some("Usage: :sidebar min <10..50%>".to_string());
                    return;
                }
            }
            "max" => {
                if let Some(val_tok) = tokens.get(1) {
                    if let Ok(v) = val_tok.trim_end_matches('%').parse::<u16>() {
                        let clamped = v.clamp(
                            self.ui_prefs.sidebar_layout.min_pct,
                            *super::ui_prefs::SIDEBAR_MAX_PCT_RANGE.end(),
                        );
                        self.ui_prefs.sidebar_layout.max_pct = clamped;
                        self.pending_actions.push_back(AppAction::SaveUiPreference {
                            key: "sidebar_max_pct".to_string(),
                            value: clamped.to_string(),
                        });
                    } else {
                        self.interaction.status_notice = Some("Usage: :sidebar max <min..60%>".to_string());
                        return;
                    }
                } else {
                    self.interaction.status_notice = Some("Usage: :sidebar max <min..60%>".to_string());
                    return;
                }
            }
            "overflow" => {
                let next = match tokens.get(1).map(|s| s.to_ascii_lowercase()).as_deref() {
                    Some("on" | "true" | "1" | "yes") => true,
                    Some("off" | "false" | "0" | "no") => false,
                    None => !self.ui_prefs.sidebar_layout.overflow,
                    _ => {
                        self.interaction.status_notice = Some("Usage: :sidebar overflow <on|off>".to_string());
                        return;
                    }
                };
                self.ui_prefs.sidebar_layout.overflow = next;
                self.pending_actions.push_back(AppAction::SaveUiPreference {
                    key: "sidebar_overflow".to_string(),
                    value: if next { "on" } else { "off" }.to_string(),
                });
            }
            other => {
                if let Some(pct_str) = other.strip_suffix('%') {
                    if let Ok(v) = pct_str.parse::<u16>() {
                        let clamped = v.clamp(
                            *super::ui_prefs::SIDEBAR_FIXED_PCT_RANGE.start(),
                            *super::ui_prefs::SIDEBAR_FIXED_PCT_RANGE.end(),
                        );
                        self.ui_prefs.sidebar_layout.mode = SidebarMode::Fixed;
                        self.ui_prefs.sidebar_layout.fixed_pct = Some(clamped);
                        self.pending_actions.push_back(AppAction::SaveUiPreference {
                            key: "sidebar_mode".to_string(),
                            value: "fixed".to_string(),
                        });
                        self.pending_actions.push_back(AppAction::SaveUiPreference {
                            key: "sidebar_fixed_pct".to_string(),
                            value: clamped.to_string(),
                        });
                    } else {
                        self.interaction.status_notice = Some(
                            "Usage: :sidebar [dynamic [min max]|fixed <cols|pct%>|min <%>|max <%>|overflow <on|off>]"
                                .to_string(),
                        );
                        return;
                    }
                } else if let Ok(v) = other.parse::<u16>() {
                    let clamped = v.clamp(
                        *super::ui_prefs::SIDEBAR_FIXED_COLS_RANGE.start(),
                        *super::ui_prefs::SIDEBAR_FIXED_COLS_RANGE.end(),
                    );
                    self.ui_prefs.sidebar_layout.mode = SidebarMode::Fixed;
                    self.ui_prefs.sidebar_layout.fixed_cols = clamped;
                    self.ui_prefs.sidebar_layout.fixed_pct = None;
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
                    self.interaction.status_notice = Some(
                        "Usage: :sidebar [dynamic [min max]|fixed <cols|pct%>|min <%>|max <%>|overflow <on|off>]"
                            .to_string(),
                    );
                    return;
                }
            }
        }
        self.maybe_queue_terminal_resize();
        self.interaction.status_notice = Some(self.ui_prefs.sidebar_layout.summary());
    }

    pub(super) fn execute_bind_command(&mut self, rest: &str) {
        let mut parts = rest.splitn(2, char::is_whitespace);
        let action_str = parts.next().unwrap_or("").trim();
        let chord_str = parts.next().unwrap_or("").trim();
        if action_str.is_empty() {
            self.execute_keybinds_command("");
            return;
        }
        let Some(action) = BindableAction::from_str(action_str) else {
            let names: Vec<&str> = BindableAction::all().iter().map(|a| a.as_str()).collect();
            self.interaction.status_notice = Some(format!(
                "Unknown action '{action_str}'. Try: {}",
                names.join(", ")
            ));
            return;
        };
        if chord_str.is_empty() {
            self.interaction.status_notice = Some(format!(
                "{} = {} (usage: :bind {} <chord>)",
                action.as_str(),
                self.ui_prefs.keymap.display_for(action),
                action.as_str()
            ));
            return;
        }
        match self.ui_prefs.keymap.bind(action, chord_str) {
            Ok(canonical) => {
                self.pending_actions
                    .push_back(AppAction::SaveKeybindingPreference {
                        action: action.as_str().to_string(),
                        binding: canonical,
                    });
                self.interaction.status_notice = Some(format!(
                    "Bound {} -> {}",
                    action.as_str(),
                    self.ui_prefs.keymap.display_for(action)
                ));
            }
            Err(err) => {
                self.interaction.status_notice = Some(format!("Invalid keybind: {err}"));
            }
        }
    }

    pub(super) fn execute_unbind_command(&mut self, rest: &str) {
        let action_str = rest.trim();
        if action_str.is_empty() {
            self.interaction.status_notice = Some("Usage: :unbind <action>".to_string());
            return;
        }
        let Some(action) = BindableAction::from_str(action_str) else {
            self.interaction.status_notice = Some(format!("Unknown action '{action_str}'"));
            return;
        };
        self.ui_prefs.keymap.unbind(action);
        self.pending_actions
            .push_back(AppAction::RemoveKeybindingPreference {
                action: action.as_str().to_string(),
            });
        self.interaction.status_notice = Some(format!(
            "Reset {} -> {}",
            action.as_str(),
            self.ui_prefs.keymap.display_for(action)
        ));
    }

    pub(super) fn execute_keybinds_command(&mut self, rest: &str) {
        let trimmed = rest.trim();
        if trimmed.eq_ignore_ascii_case("custom") {
            let custom = self.ui_prefs.keymap.custom_entries();
            if custom.is_empty() {
                self.set_typed_notice(
                    super::render_cache::StatusNoticeKind::Info,
                    "No custom keybindings; defaults active",
                    None,
                );
            } else {
                let summary = custom
                    .into_iter()
                    .map(|(a, d)| format!("{}={d}", a.as_str()))
                    .collect::<Vec<_>>()
                    .join(" · ");
                self.set_typed_notice(
                    super::render_cache::StatusNoticeKind::Info,
                    format!("Custom keybinds: {summary}"),
                    None,
                );
            }
            return;
        }
        let query = if trimmed.is_empty() {
            "keybind"
        } else {
            trimmed
        };
        self.prepare_for_modal();
        self.modals.active = Some(super::OverlayModal::Help(super::HelpModalState {
            scroll_offset: 0,
            max_scroll: 0,
            filter_active: false,
            filter_input: crate::ui::SingleLineInput::new(query),
        }));
    }

    pub(super) fn execute_keymap_command(&mut self, rest: &str) {
        let trimmed = rest.trim();
        if trimmed.is_empty() {
            self.interaction.status_notice = Some(self.ui_prefs.keymap.preset.current_status_notice());
            return;
        }
        let next_profile = if trimmed.eq_ignore_ascii_case("auto") {
            None
        } else {
            match KeymapPreset::from_str(trimmed) {
                Ok(KeymapPreset::MacOs) => Some("macos".to_string()),
                Ok(KeymapPreset::Standard) => Some("linux".to_string()),
                Err(err) => {
                    self.interaction.status_notice = Some(err);
                    return;
                }
            }
        };
        self.ui_prefs.keymap_profile = next_profile.clone();
        let provider = resolve_provider(self.ui_prefs.keymap_profile.as_deref());
        self.ui_prefs.keymap = self.ui_prefs.keymap.with_provider_preserving_custom(&*provider);
        self.pending_actions
            .push_back(AppAction::SaveKeymapProfile {
                profile: next_profile,
            });
        self.interaction.status_notice = Some(self.ui_prefs.keymap.preset.status_notice());
    }

    pub(crate) fn set_mouse_capture_enabled(&mut self, enabled: bool) {
        self.ui_prefs.mouse_capture = enabled;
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

    pub(super) fn execute_mouse_command(&mut self, rest: &str) {
        let trimmed = rest.trim().to_ascii_lowercase();
        let next = match trimmed.as_str() {
            "" => !self.ui_prefs.mouse_capture,
            "on" | "true" | "1" | "yes" => true,
            "off" | "false" | "0" | "no" => false,
            _ => {
                self.interaction.status_notice = Some("Usage: :mouse [on|off]".to_string());
                return;
            }
        };
        self.set_mouse_capture_enabled(next);
    }
}
