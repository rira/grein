use crate::split::SlotId;
use crate::stage_views::StageViewId;

use super::types::{App, FocusedPane};

impl App {
    pub fn active_stage_view(&self) -> Option<StageViewId> {
        if self.is_worktree_diff_preview()
            || self.interaction.inspected_subagent.is_some()
            || self.interaction.trace_inspector.is_some()
        {
            return None;
        }
        if self.interaction.control_tower.is_some() {
            Some(StageViewId::ControlTower)
        } else if self.interaction.race_scorecard.is_some() {
            Some(StageViewId::RaceScorecard)
        } else if self.interaction.snapshots_timeline.is_some() {
            Some(StageViewId::Snapshots)
        } else {
            None
        }
    }

    pub fn reset_stage_overlays(&mut self) {
        self.reset_control_tower_state();
        self.reset_race_scorecard_state();
        self.reset_snapshots_timeline_state();
    }

    pub(crate) fn reset_right_pane_previews_state(&mut self) {
        self.reset_subagent_inspector_state();
        self.reset_trace_inspector_state();
        self.reset_stage_overlays();
    }

    pub(crate) fn close_all_right_pane_previews(&mut self) {
        self.clear_inspected_subagent();
        self.reset_trace_inspector_state();
        self.reset_stage_overlays();
    }

    pub(crate) fn exit_active_right_pane_overlay(&mut self) {
        if self.interaction.inspected_subagent.is_some() {
            self.exit_subagent_inspector();
        }
        if self.interaction.trace_inspector.is_some() {
            self.exit_trace_inspector();
        }
        if self.interaction.control_tower.is_some() {
            self.exit_control_tower();
        }
        if self.interaction.race_scorecard.is_some() {
            self.exit_race_scorecard();
        }
        if self.interaction.snapshots_timeline.is_some() {
            self.exit_snapshots_timeline();
        }
    }

    fn restore_focus_for_stage_exit(&mut self) -> FocusedPane {
        if self.active_is_group() {
            self.ui_prefs.sidebar_hidden = false;
            FocusedPane::Tree
        } else if self.active_is_terminal() {
            FocusedPane::Terminal
        } else {
            FocusedPane::Composer
        }
    }

    pub(super) fn finish_stage_view_exit(&mut self) {
        self.clear_pane_selection();

        if self.split.is_split() {
            let stage_slot = self.split.stage_slot_id();
            if self.split.is_stage_focused() {
                let active_id = self.thread_store.active_thread_id.clone();
                let target_slot = self
                    .split
                    .active_stage
                    .as_deref()
                    .filter(|&sid| sid == active_id && !self.is_group_thread(sid))
                    .map(|_| stage_slot)
                    .or_else(|| self.split.pinned_slot_for_thread(&active_id))
                    .or_else(|| {
                        self.split
                            .last_focused_pane
                            .filter(|&s| s != stage_slot && s.index() < self.split.pane_count())
                    })
                    .or_else(|| {
                        (0..self.split.pane_count())
                            .filter_map(SlotId::from_index)
                            .find(|&s| s != stage_slot)
                    });
                if let Some(slot) = target_slot {
                    let _ = self.split.focus_slot(slot);
                    if let Some(tid) = self.split.thread_at_slot(slot.index()).map(str::to_string) {
                        if tid != self.thread_store.active_thread_id
                            && self.thread_store.threads.iter().any(|t| t.id == tid)
                        {
                            self.switch_thread(tid);
                        }
                    }
                }
            }
            if self.interaction.focused_pane == FocusedPane::Transcript {
                self.interaction.focused_pane = self.restore_focus_for_stage_exit();
            }
        } else if matches!(
            self.interaction.focused_pane,
            FocusedPane::Transcript | FocusedPane::Composer | FocusedPane::Terminal
        ) {
            self.interaction.focused_pane = self.restore_focus_for_stage_exit();
        }
    }
}
