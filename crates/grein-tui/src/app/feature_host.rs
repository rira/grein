use crate::engine_port::SideQuestionContextMode;
use crate::features::{FeatureId, HostEffect, HostView, NoticeKind};

use super::modal_host::ModalHost;
use super::render_cache::StatusNoticeKind;
use super::tower_rows::TowerScope;
use super::types::{App, FocusedPane};

impl App {
    pub fn host_view(&self) -> HostView<'_> {
        HostView {
            active_thread_id: &self.thread_store.active_thread_id,
            active_is_group: self.active_is_group(),
            active_is_terminal: self.active_is_terminal(),
            is_split: self.split.is_split(),
            stage_focused: self.split.is_stage_focused(),
            has_active_modal: self.has_active_modal(),
            has_pane_selection: self.interaction.pane_selection.is_some(),
            has_copyable_selection: self
                .interaction
                .pane_selection
                .as_ref()
                .is_some_and(|s| s.is_copyable()),
            theme: &self.ui_prefs.theme_palette,
            keymap: &self.ui_prefs.keymap,
            half_page_lines: self.half_page_scroll_lines(),
            full_page_lines: self.full_page_scroll_lines(),
            last_frame_area: self.interaction.last_frame_area,
        }
    }

    pub(crate) fn host_view_for_modals(&mut self) -> (HostView<'_>, &mut ModalHost) {
        let active_is_group = self.active_is_group();
        let active_is_terminal = self.active_is_terminal();
        let is_split = self.split.is_split();
        let stage_focused = self.split.is_stage_focused();
        let has_active_modal = self.has_active_modal();
        let has_pane_selection = self.interaction.pane_selection.is_some();
        let has_copyable_selection = self
            .interaction
            .pane_selection
            .as_ref()
            .is_some_and(|s| s.is_copyable());
        let half_page_lines = self.half_page_scroll_lines();
        let full_page_lines = self.full_page_scroll_lines();
        let last_frame_area = self.interaction.last_frame_area;
        let host = HostView {
            active_thread_id: &self.thread_store.active_thread_id,
            active_is_group,
            active_is_terminal,
            is_split,
            stage_focused,
            has_active_modal,
            has_pane_selection,
            has_copyable_selection,
            theme: &self.ui_prefs.theme_palette,
            keymap: &self.ui_prefs.keymap,
            half_page_lines,
            full_page_lines,
            last_frame_area,
        };
        (host, &mut self.modals)
    }

    pub fn apply_host_effects(&mut self, effects: Vec<HostEffect>) {
        self.apply_host_effects_for(None, effects);
    }

    pub fn apply_host_effects_for(&mut self, source: Option<FeatureId>, effects: Vec<HostEffect>) {
        for effect in effects {
            match effect {
                HostEffect::QueueAction(action) => {
                    self.pending_actions.push_back(action);
                }
                HostEffect::SwitchThread(thread_id) => {
                    self.switch_thread(thread_id);
                }
                HostEffect::ShowNotice {
                    kind,
                    message,
                    detail,
                } => {
                    let status_kind = match kind {
                        NoticeKind::Info => StatusNoticeKind::Info,
                        NoticeKind::Success => StatusNoticeKind::Success,
                        NoticeKind::Warning => StatusNoticeKind::Warning,
                        NoticeKind::Error => StatusNoticeKind::Error,
                    };
                    let text = match detail {
                        Some(extra) if !extra.trim().is_empty() => format!("{message}: {extra}"),
                        _ => message,
                    };
                    self.set_typed_notice(status_kind, text, None);
                }
                HostEffect::OpenFeature(feature_id) => match feature_id {
                    FeatureId::ControlTower => self.open_control_tower(TowerScope::Workspace),
                    FeatureId::TraceInspector => {
                        let thread_id = self.thread_store.active_thread_id.clone();
                        self.open_trace_inspector(&thread_id);
                    }
                    FeatureId::ForkAndRace => self.open_race_scorecard(None),
                    FeatureId::TimeTravelSnapshots => self.open_snapshots_timeline(None, None),
                    FeatureId::SideQuestions => {
                        self.open_side_question_modal(SideQuestionContextMode::Btw, None);
                    }
                },
                HostEffect::CloseSelf => match source {
                    Some(FeatureId::SideQuestions) => self.close_side_question_modal(),
                    Some(FeatureId::TimeTravelSnapshots) => self.exit_snapshots_timeline(),
                    Some(FeatureId::ForkAndRace) => self.exit_race_scorecard(),
                    Some(FeatureId::ControlTower) => self.exit_control_tower(),
                    Some(FeatureId::TraceInspector) => self.exit_trace_inspector(),
                    None => {}
                },
                HostEffect::ClearPaneSelection => {
                    self.clear_pane_selection();
                }
                HostEffect::CopyActiveSelection => {
                    let _ = self.copy_active_selection();
                }
                HostEffect::CopyText { label, text } => {
                    self.finish_copy_to_clipboard(label, text);
                }
                HostEffect::PasteFromClipboard => {
                    let _ = self.paste_from_clipboard();
                }
                HostEffect::SyncFocusOut => {
                    self.sync_focus_out();
                }
                HostEffect::ResetFocusToComposer => {
                    self.set_focus(FocusedPane::Composer);
                }
            }
        }
    }
}
