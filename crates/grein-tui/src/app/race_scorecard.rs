use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use grein_core::{RaceApplyPreflight, RaceId, RaceResolutionMode, RaceSnapshot};
use ratatui::layout::Position;

use crate::stage_views::StageViewId;
use crate::ui::tree::TreeNode;

use super::render_cache::StatusNoticeKind;
use super::types::{App, AppAction, FocusedPane, SidebarView};

const RACE_DOUBLE_CLICK_WINDOW: Duration = Duration::from_millis(500);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RaceHitRow {
    pub screen_y: u16,
    pub slot: usize,
    pub thread_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArmedRaceAction {
    pub race_id: RaceId,
    pub winner_thread_id: String,
    pub mode: RaceResolutionMode,
    pub allow_dirty_target: bool,
    pub requires_dirty_override: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RaceScorecardState {
    pub race_id: RaceId,
    pub selected_slot: usize,
    pub scroll_y: usize,
    pub max_scroll: usize,
    pub ensure_selected_visible: bool,
    pub hit_map: Vec<RaceHitRow>,
    pub armed_action: Option<ArmedRaceAction>,
    pub last_clicked_slot: Option<(usize, Instant)>,
}

impl RaceScorecardState {
    pub fn new(race_id: RaceId) -> Self {
        Self {
            race_id,
            selected_slot: 0,
            scroll_y: 0,
            max_scroll: 0,
            ensure_selected_visible: true,
            hit_map: Vec::new(),
            armed_action: None,
            last_clicked_slot: None,
        }
    }

    pub fn scroll_up(&mut self, lines: usize) {
        self.scroll_y = self.scroll_y.saturating_sub(lines);
        self.ensure_selected_visible = false;
    }

    pub fn scroll_down(&mut self, lines: usize) {
        self.scroll_y = self.scroll_y.saturating_add(lines).min(self.max_scroll);
        self.ensure_selected_visible = false;
    }
}

fn sort_races_newest_first(races: &mut [RaceSnapshot]) {
    races.sort_by(|a, b| {
        b.created_at_ms
            .cmp(&a.created_at_ms)
            .then_with(|| b.id.cmp(&a.id))
    });
}

struct SelectedRacerContext {
    race_id: RaceId,
    is_terminal: bool,
    thread_id: String,
    worktree_path: Option<String>,
    branch_name: Option<String>,
    preflight: Option<RaceApplyPreflight>,
}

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
        } else {
            None
        }
    }

    pub fn active_race_for_scorecard(&self) -> Option<&RaceSnapshot> {
        let state = self.interaction.race_scorecard.as_ref()?;
        self.interaction.races.iter().find(|r| r.id == state.race_id)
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
        let Some(race_id) = self.interaction.race_scorecard.as_ref().map(|s| s.race_id) else {
            return;
        };
        let Some((racer_count, is_terminal)) = self
            .interaction
            .races
            .iter()
            .find(|r| r.id == race_id)
            .map(|r| (r.racers.len(), r.status.is_terminal()))
        else {
            return;
        };
        if let Some(ref mut scorecard) = self.interaction.race_scorecard {
            if racer_count == 0 {
                scorecard.selected_slot = 0;
                scorecard.armed_action = None;
            } else {
                scorecard.selected_slot = scorecard.selected_slot.min(racer_count - 1);
            }
            if is_terminal {
                scorecard.armed_action = None;
            }
        }
    }

    fn resolve_target_race_id(&self, explicit: Option<RaceId>) -> Option<RaceId> {
        if let Some(id) = explicit {
            return self.interaction.races.iter().find(|r| r.id == id).map(|r| r.id);
        }
        let active = self.thread_store.active_thread_id.as_str();
        self.interaction
            .races
            .iter()
            .find(|r| {
                r.parent_thread_id.to_string() == active
                    || r.racers.iter().any(|rc| rc.thread_id.to_string() == active)
            })
            .or_else(|| self.interaction.races.first())
            .map(|r| r.id)
    }

    pub fn open_race_scorecard(&mut self, race_id: Option<RaceId>) {
        if !self.interaction.stage_views.is_enabled(StageViewId::RaceScorecard) {
            self.set_typed_notice(
                StatusNoticeKind::Warning,
                "Race Scorecard is disabled in stage view settings",
                None,
            );
            return;
        }
        let Some(target_id) = self.resolve_target_race_id(race_id) else {
            let msg = if race_id.is_some() {
                "Race not found"
            } else {
                "No fork-and-race runs yet — use /:race new to start one"
            };
            self.set_typed_notice(StatusNoticeKind::Info, msg, None);
            return;
        };

        self.clear_inspected_subagent();
        self.reset_trace_inspector_state();
        self.reset_control_tower_state();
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

    fn restore_focus_for_race_exit(&mut self) -> FocusedPane {
        if self.active_is_group() {
            self.ui_prefs.sidebar_hidden = false;
            FocusedPane::Tree
        } else if self.active_is_terminal() {
            FocusedPane::Terminal
        } else {
            FocusedPane::Composer
        }
    }

    pub fn exit_race_scorecard(&mut self) {
        if self.interaction.race_scorecard.take().is_none() {
            return;
        }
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
                            .filter_map(crate::split::SlotId::from_index)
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
                self.interaction.focused_pane = self.restore_focus_for_race_exit();
            }
        } else if matches!(
            self.interaction.focused_pane,
            FocusedPane::Transcript | FocusedPane::Composer | FocusedPane::Terminal
        ) {
            self.interaction.focused_pane = self.restore_focus_for_race_exit();
        }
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
        let Some(max_scroll) = max_scroll else {
            return;
        };
        let Some(ref mut scorecard) = self.interaction.race_scorecard else {
            return;
        };
        scorecard.max_scroll = max_scroll;
        scorecard.scroll_y = scroll_y.min(max_scroll);
        scorecard.hit_map = hit_map;
        scorecard.ensure_selected_visible = false;
    }

    fn selected_racer_context(&self) -> Option<SelectedRacerContext> {
        let state = self.interaction.race_scorecard.as_ref()?;
        let race = self.interaction.races.iter().find(|r| r.id == state.race_id)?;
        let racer = race.racers.get(state.selected_slot)?;
        Some(SelectedRacerContext {
            race_id: race.id,
            is_terminal: race.status.is_terminal(),
            thread_id: racer.thread_id.to_string(),
            worktree_path: racer.worktree_path.clone(),
            branch_name: racer.branch_name.clone(),
            preflight: racer.preflight.clone(),
        })
    }

    fn move_race_slot(&mut self, target_slot: usize) {
        let count = self
            .active_race_for_scorecard()
            .map_or(0, |r| r.racers.len());
        let Some(ref mut scorecard) = self.interaction.race_scorecard else {
            return;
        };
        if count == 0 {
            scorecard.selected_slot = 0;
            scorecard.armed_action = None;
            return;
        }
        let clamped = target_slot.min(count - 1);
        if clamped != scorecard.selected_slot {
            scorecard.armed_action = None;
        }
        scorecard.selected_slot = clamped;
        scorecard.ensure_selected_visible = true;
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
            crate::runner::rebuild_tree_nodes(self);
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

    fn set_armed_action(
        &mut self,
        race_id: RaceId,
        winner_thread_id: String,
        mode: RaceResolutionMode,
        requires_dirty_override: bool,
    ) {
        if let Some(ref mut scorecard) = self.interaction.race_scorecard {
            scorecard.armed_action = Some(ArmedRaceAction {
                race_id,
                winner_thread_id,
                mode,
                allow_dirty_target: false,
                requires_dirty_override,
            });
        }
    }

    fn arm_race_resolution(
        &mut self,
        race_id: RaceId,
        winner_thread_id: String,
        mode: RaceResolutionMode,
        preflight: Option<RaceApplyPreflight>,
    ) {
        if mode == RaceResolutionMode::Apply {
            match preflight {
                Some(RaceApplyPreflight::DirtyTarget { dirty_files }) => {
                    self.set_armed_action(race_id, winner_thread_id, mode, true);
                    self.set_typed_notice(
                        StatusNoticeKind::Warning,
                        format!(
                            "Target workspace has {dirty_files} dirty file(s) — press y to arm dirty override (or clean target first)"
                        ),
                        None,
                    );
                    return;
                }
                Some(RaceApplyPreflight::Unsupported { reason }) => {
                    self.set_typed_notice(
                        StatusNoticeKind::Warning,
                        format!("Apply unavailable ({reason}) — use o to adopt or s to keep"),
                        None,
                    );
                    return;
                }
                Some(RaceApplyPreflight::Conflicts { files }) => {
                    self.set_armed_action(race_id, winner_thread_id, mode, false);
                    self.set_typed_notice(
                        StatusNoticeKind::Warning,
                        format!(
                            "Apply armed ({} file conflict(s) detected) — press y to confirm or n/Esc to cancel",
                            files.len()
                        ),
                        None,
                    );
                    return;
                }
                Some(RaceApplyPreflight::Clean) | None => {}
            }
        }

        self.set_armed_action(race_id, winner_thread_id, mode, false);
        let (kind, msg) = match mode {
            RaceResolutionMode::Apply => (
                StatusNoticeKind::Info,
                "Apply winner armed — press y to confirm or n/Esc to cancel",
            ),
            RaceResolutionMode::Adopt => (
                StatusNoticeKind::Info,
                "Adopt winner worktree armed — press y to confirm or n/Esc to cancel",
            ),
            RaceResolutionMode::Keep => (
                StatusNoticeKind::Info,
                "Keep all racer branches armed — press y to confirm or n/Esc to cancel",
            ),
            RaceResolutionMode::Discard => (
                StatusNoticeKind::Warning,
                "Cancel race armed — press y to confirm or n/Esc to cancel",
            ),
        };
        self.set_typed_notice(kind, msg, None);
    }

    fn confirm_armed_race_action(&mut self) -> bool {
        let needs_second_confirm = self
            .interaction
            .race_scorecard
            .as_ref()
            .and_then(|s| s.armed_action.as_ref())
            .is_some_and(|a| a.requires_dirty_override && !a.allow_dirty_target);

        if needs_second_confirm {
            if let Some(armed) = self
                .interaction
                .race_scorecard
                .as_mut()
                .and_then(|s| s.armed_action.as_mut())
            {
                armed.allow_dirty_target = true;
            }
            self.set_typed_notice(
                StatusNoticeKind::Warning,
                "Dirty override armed — press y again to force apply over dirty target, or n/Esc to cancel",
                None,
            );
            return true;
        }

        let Some(armed) = self
            .interaction
            .race_scorecard
            .as_mut()
            .and_then(|s| s.armed_action.take())
        else {
            return false;
        };

        if armed.mode == RaceResolutionMode::Discard {
            self.pending_actions
                .push_back(AppAction::CancelRace { race_id: armed.race_id });
            self.set_typed_notice(StatusNoticeKind::Info, "Cancelling race...", None);
        } else {
            let prune_losers = matches!(
                armed.mode,
                RaceResolutionMode::Adopt | RaceResolutionMode::Apply
            );
            self.pending_actions
                .push_back(AppAction::ResolveRaceWinner {
                    race_id: armed.race_id,
                    winner_thread_id: armed.winner_thread_id,
                    mode: armed.mode,
                    allow_dirty_target: armed.allow_dirty_target,
                    prune_losers,
                });
            self.set_typed_notice(
                StatusNoticeKind::Info,
                format!("Resolving race ({})...", armed.mode),
                None,
            );
        }
        true
    }

    pub(super) fn handle_key_race_scorecard(&mut self, key: KeyEvent) -> bool {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);
        let no_ctrl_alt = !ctrl && !alt;

        if self.interaction.race_scorecard.is_none() {
            return false;
        }
        if key.code == KeyCode::Esc && no_ctrl_alt {
            if self
                .interaction
                .race_scorecard
                .as_mut()
                .is_some_and(|s| s.armed_action.take().is_some())
            {
                self.set_typed_notice(StatusNoticeKind::Info, "Race action disarmed", None);
            } else if self.interaction.pane_selection.is_some() {
                self.clear_pane_selection();
            } else {
                self.exit_race_scorecard();
            }
            self.sync_focus_out();
            return true;
        }
        if key.code == KeyCode::Char('n') && no_ctrl_alt && !shift {
            if self
                .interaction
                .race_scorecard
                .as_mut()
                .is_some_and(|s| s.armed_action.take().is_some())
            {
                self.set_typed_notice(StatusNoticeKind::Info, "Race action disarmed", None);
            }
            self.sync_focus_out();
            return true;
        }
        if key.code == KeyCode::Char('q') && no_ctrl_alt && !shift {
            self.exit_race_scorecard();
            self.sync_focus_out();
            return true;
        }

        match (key.code, ctrl, alt, shift) {
            (KeyCode::PageUp, false, false, false) | (KeyCode::Char('u' | 'U'), true, false, _) => {
                let step = self.half_page_scroll_lines();
                self.scroll_race_scorecard_up(step);
            }
            (KeyCode::PageDown, false, false, false)
            | (KeyCode::Char('d' | 'D'), true, false, _) => {
                let step = self.half_page_scroll_lines();
                self.scroll_race_scorecard_down(step);
            }
            (KeyCode::Char('b' | 'B'), true, false, _) => {
                let step = self.full_page_scroll_lines();
                self.scroll_race_scorecard_up(step);
            }
            (KeyCode::Char('f' | 'F'), true, false, _) => {
                let step = self.full_page_scroll_lines();
                self.scroll_race_scorecard_down(step);
            }
            (KeyCode::Up, false, false, false) | (KeyCode::Char('k'), false, false, false) => {
                let cur = self.interaction.race_scorecard.as_ref().map_or(0, |s| s.selected_slot);
                self.move_race_slot(cur.saturating_sub(1));
            }
            (KeyCode::Down, false, false, false) | (KeyCode::Char('j'), false, false, false) => {
                let cur = self.interaction.race_scorecard.as_ref().map_or(0, |s| s.selected_slot);
                self.move_race_slot(cur.saturating_add(1));
            }
            (KeyCode::Home, false, false, false) => self.move_race_slot(0),
            (KeyCode::End, false, false, false) => {
                let last = self.active_race_for_scorecard().map_or(0, |r| r.racers.len().saturating_sub(1));
                self.move_race_slot(last);
            }
            (KeyCode::Enter, false, false, false) => {
                if let Some(ctx) = self.selected_racer_context() {
                    self.jump_to_race_racer_thread(&ctx.thread_id);
                }
                return true;
            }
            (KeyCode::Char('d'), false, false, false) => {
                if let Some(ctx) = self.selected_racer_context() {
                    self.open_worktree_diff_for_racer(
                        &ctx.thread_id,
                        ctx.worktree_path.as_deref(),
                        ctx.branch_name.as_deref(),
                    );
                }
                return true;
            }
            (KeyCode::Char('t'), false, false, false) => {
                if let Some(ctx) = self.selected_racer_context() {
                    if self.is_terminal_thread(&ctx.thread_id) || self.is_group_thread(&ctx.thread_id) {
                        self.set_persistent_notice("Execution trace is only available for agent threads");
                    } else {
                        self.reset_race_scorecard_state();
                        self.open_trace_inspector(&ctx.thread_id);
                    }
                }
                return true;
            }
            (KeyCode::Char('r'), false, false, false) => {
                if let Some(ctx) = self.selected_racer_context() {
                    self.pending_actions.push_back(AppAction::PreflightRaceWinner {
                        race_id: ctx.race_id,
                        winner_thread_id: ctx.thread_id,
                    });
                    self.set_typed_notice(StatusNoticeKind::Info, "Checking apply preflight...", None);
                }
            }
            (KeyCode::Char(c @ ('a' | 'o' | 's' | 'x')), false, false, false) => {
                if let Some(ctx) = self.selected_racer_context() {
                    if ctx.is_terminal {
                        let msg = if c == 'x' { "Race is already finished" } else { "Race is already resolved" };
                        self.set_typed_notice(StatusNoticeKind::Warning, msg, None);
                    } else {
                        let (mode, preflight_arg) = match c {
                            'a' => (RaceResolutionMode::Apply, ctx.preflight),
                            'o' => (RaceResolutionMode::Adopt, None),
                            's' => (RaceResolutionMode::Keep, None),
                            _ => (RaceResolutionMode::Discard, None),
                        };
                        self.arm_race_resolution(ctx.race_id, ctx.thread_id, mode, preflight_arg);
                    }
                }
            }
            (KeyCode::Char('y'), false, false, false) => {
                let _ = self.confirm_armed_race_action();
            }
            _ => return false,
        }
        self.sync_focus_out();
        true
    }

    pub(super) fn handle_race_scorecard_press(&mut self, pos: Position) -> bool {
        let Some((hit_slot, hit_tid)) = self
            .interaction
            .race_scorecard
            .as_ref()
            .and_then(|s| s.hit_map.iter().find(|h| h.screen_y == pos.y))
            .map(|h| (h.slot, h.thread_id.clone()))
        else {
            self.clear_pane_selection();
            return self.is_race_scorecard_visible();
        };

        let is_double_click = self
            .interaction
            .race_scorecard
            .as_ref()
            .and_then(|s| s.last_clicked_slot)
            .is_some_and(|(prev_slot, prev_at)| {
                prev_slot == hit_slot && prev_at.elapsed() <= RACE_DOUBLE_CLICK_WINDOW
            });

        self.move_race_slot(hit_slot);
        if let Some(ref mut scorecard) = self.interaction.race_scorecard {
            scorecard.last_clicked_slot = Some((hit_slot, Instant::now()));
        }

        if is_double_click {
            self.jump_to_race_racer_thread(&hit_tid);
        }
        true
    }
}
