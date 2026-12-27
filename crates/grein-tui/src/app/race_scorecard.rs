use crossterm::event::KeyEvent;
use grein_core::{RaceId, RaceSnapshot};
use ratatui::layout::Position;

use crate::features::race::{
    dispatch_scorecard_key, dispatch_scorecard_press, resolve_target_race_id,
    sort_races_newest_first, sync_scorecard_selection, RaceHostIntent,
};
pub use crate::features::race::{ArmedRaceAction, RaceHitRow, RaceScorecardState};
use crate::features::FeatureId;
use crate::stage_views::StageViewId;
use crate::ui::tree::TreeNode;

use super::render_cache::StatusNoticeKind;
use super::types::{App, AppAction, FocusedPane, SidebarView};

impl App {
    pub fn is_race_scorecard_visible(&self) -> bool {
        self.interaction.race_scorecard.is_some() && !self.is_worktree_diff_preview()
    }

    pub fn is_focused_race_scorecard_active(&self) -> bool {
        self.is_race_scorecard_visible()
            && (!self.split.is_split() || self.split.is_stage_focused())
    }

    pub fn reset_race_scorecard_state(&mut self) {
        self.interaction.race_scorecard = None;
    }

    pub fn active_race_for_scorecard(&self) -> Option<&RaceSnapshot> {
        let state = self.interaction.race_scorecard.as_ref()?;
        self.interaction
            .races
            .iter()
            .find(|r| r.id == state.race_id)
    }

    pub fn upsert_race_snapshot(&mut self, race: RaceSnapshot) {
        if let Some(existing) = self.interaction.races.iter_mut().find(|r| r.id == race.id) {
            *existing = race;
        } else {
            self.interaction.races.push(race);
        }
        sort_races_newest_first(&mut self.interaction.races);
        self.sync_race_scorecard_selection();
    }

    pub fn apply_races_listed(&mut self, mut races: Vec<RaceSnapshot>) {
        sort_races_newest_first(&mut races);
        self.interaction.races = races;
        if let Some(ref state) = self.interaction.race_scorecard {
            let still_exists = self.interaction.races.iter().any(|r| r.id == state.race_id);
            if !still_exists {
                self.interaction.race_scorecard = None;
                return;
            }
        }
        self.sync_race_scorecard_selection();
    }

    fn sync_race_scorecard_selection(&mut self) {
        let Some(ref mut scorecard) = self.interaction.race_scorecard else {
            return;
        };
        sync_scorecard_selection(scorecard, &self.interaction.races);
    }

    pub fn open_race_scorecard(&mut self, race_id: Option<RaceId>) {
        if !self
            .interaction
            .stage_views
            .is_enabled(StageViewId::RaceScorecard)
        {
            self.set_typed_notice(
                StatusNoticeKind::Warning,
                "Race Scorecard is disabled in stage view settings",
                None,
            );
            return;
        }
        let Some(target_id) = resolve_target_race_id(
            &self.interaction.races,
            &self.thread_store.active_thread_id,
            race_id,
        ) else {
            let msg = if race_id.is_some() {
                "Race not found"
            } else {
                "No fork-and-race runs yet — use /:race new to start one"
            };
            self.set_typed_notice(StatusNoticeKind::Info, msg, None);
            return;
        };

        self.close_all_right_pane_previews();
        self.clear_pane_selection();
        self.worktree_panel.sidebar_view = SidebarView::Grein;
        self.worktree_panel.worktree_filter_active = false;

        self.interaction.race_scorecard = Some(RaceScorecardState::new(target_id));
        self.sync_race_scorecard_selection();

        if self.split.is_split() {
            let stage_slot = self.split.stage_slot_id();
            let _ = self.split.focus_slot(stage_slot);
        }
        self.interaction.focused_pane = FocusedPane::Transcript;
        self.sync_focus_out();
    }

    pub fn exit_race_scorecard(&mut self) {
        if self.interaction.race_scorecard.take().is_none() {
            return;
        }
        self.finish_stage_view_exit();
    }

    pub fn scroll_race_scorecard_up(&mut self, lines: usize) {
        if let Some(ref mut scorecard) = self.interaction.race_scorecard {
            scorecard.scroll_up(lines);
        }
    }

    pub fn scroll_race_scorecard_down(&mut self, lines: usize) {
        if let Some(ref mut scorecard) = self.interaction.race_scorecard {
            scorecard.scroll_down(lines);
        }
    }

    pub fn apply_race_scorecard_layout(
        &mut self,
        max_scroll: Option<usize>,
        scroll_y: usize,
        hit_map: Vec<RaceHitRow>,
    ) {
        if let Some(ref mut scorecard) = self.interaction.race_scorecard {
            scorecard.apply_layout(max_scroll, scroll_y, hit_map);
        }
    }

    fn jump_to_race_racer_thread(&mut self, thread_id: &str) {
        if thread_id.is_empty() || !self.thread_store.threads.iter().any(|t| t.id == thread_id) {
            self.set_typed_notice(
                StatusNoticeKind::Warning,
                "Selected racer thread is not present in workspace",
                None,
            );
            return;
        }
        let was_same = thread_id == self.thread_store.active_thread_id;
        let activated = self.request_activate_thread(thread_id, true);
        if activated && was_same {
            self.exit_race_scorecard();
            self.interaction.focused_pane = if self.is_group_thread(thread_id) {
                FocusedPane::Tree
            } else if self.is_terminal_thread(thread_id) {
                FocusedPane::Terminal
            } else {
                FocusedPane::Composer
            };
            self.sync_focus_out();
        }
    }

    fn open_worktree_diff_for_racer(
        &mut self,
        thread_id: &str,
        worktree_path: Option<&str>,
        branch_name: Option<&str>,
    ) {
        let filter_hint = self
            .thread_store
            .thread_meta
            .get(thread_id)
            .and_then(|m| m.git_branch.as_deref())
            .or(branch_name)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let was_same = thread_id == self.thread_store.active_thread_id;
        if !self.request_activate_thread(thread_id, false) {
            return;
        }
        if was_same {
            self.exit_race_scorecard();
        }
        if self.unfold_ancestors_for(thread_id)
            || !self
                .thread_store
                .tree
                .nodes
                .iter()
                .any(|n| matches!(n, TreeNode::Thread(t) if t.id == thread_id))
        {
            super::tree_order::rebuild_tree_nodes(self);
        }
        self.select_active_thread_in_tree();
        self.open_worktrees_sidebar_view(filter_hint);
        let diff_cwd = self
            .thread_store
            .thread_meta
            .get(thread_id)
            .and_then(|m| m.cwd.as_deref())
            .or(worktree_path)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        if let Some(cwd) = diff_cwd {
            self.worktree_panel.worktree_diff_path = Some(cwd.clone());
            self.worktree_panel.worktree_diff_in_flight = Some(cwd.clone());
            self.pending_actions
                .push_back(AppAction::FetchWorktreeDiff { path: cwd });
        }
    }

    fn apply_race_host_intent(&mut self, intent: RaceHostIntent) {
        match intent {
            RaceHostIntent::JumpToRacer { thread_id } => {
                self.jump_to_race_racer_thread(&thread_id);
            }
            RaceHostIntent::OpenWorktreeDiff {
                thread_id,
                worktree_path,
                branch_name,
            } => {
                self.open_worktree_diff_for_racer(
                    &thread_id,
                    worktree_path.as_deref(),
                    branch_name.as_deref(),
                );
            }
            RaceHostIntent::OpenTraceInspector { thread_id } => {
                if self.is_terminal_thread(&thread_id) || self.is_group_thread(&thread_id) {
                    self.set_persistent_notice(
                        "Execution trace is only available for agent threads",
                    );
                } else {
                    self.reset_race_scorecard_state();
                    self.open_trace_inspector(&thread_id);
                }
                self.sync_focus_out();
            }
        }
    }

    pub(super) fn handle_key_race_scorecard(&mut self, key: KeyEvent) -> bool {
        let Some(mut scorecard) = self.interaction.race_scorecard.take() else {
            return false;
        };
        let (outcome, intent) = {
            let host = self.host_view();
            let race = self
                .interaction
                .races
                .iter()
                .find(|r| r.id == scorecard.race_id);
            dispatch_scorecard_key(&mut scorecard, race, key, &host)
        };
        self.interaction.race_scorecard = Some(scorecard);
        if let Some(intent) = intent {
            self.apply_race_host_intent(intent);
            return true;
        }
        self.apply_host_effects_for(Some(FeatureId::ForkAndRace), outcome.effects);
        outcome.handled
    }

    pub(super) fn handle_race_scorecard_press(&mut self, pos: Position) -> bool {
        let Some(mut scorecard) = self.interaction.race_scorecard.take() else {
            self.clear_pane_selection();
            return false;
        };
        let (outcome, intent) = {
            let race = self
                .interaction
                .races
                .iter()
                .find(|r| r.id == scorecard.race_id);
            dispatch_scorecard_press(&mut scorecard, race, pos)
        };
        self.interaction.race_scorecard = Some(scorecard);
        if let Some(intent) = intent {
            self.apply_race_host_intent(intent);
            return true;
        }
        self.apply_host_effects_for(Some(FeatureId::ForkAndRace), outcome.effects);
        self.is_race_scorecard_visible()
    }
}
