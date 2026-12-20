use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use grein_core::{RaceApplyPreflight, RaceId, RaceResolutionMode, RaceSnapshot};
use ratatui::layout::{Position, Rect};
use ratatui::widgets::Borders;
use ratatui::Frame;

use crate::app::AppAction;
use crate::render::race_pane::render_race_scorecard_with_snapshot;
use crate::status::now_epoch_ms;

use super::spi::{
    FeatureCommandSpec, FeatureDescriptor, FeatureEventOutcome, FeatureId, FeatureKeybindSpec,
    FeatureKind, HostEffect, HostView, KeyScope, NoticeKind, StageFeatureComponent,
};

pub const RACE_DOUBLE_CLICK_WINDOW: Duration = Duration::from_millis(500);

pub static RACE_DESCRIPTOR: FeatureDescriptor = FeatureDescriptor {
    id: FeatureId::ForkAndRace,
    slug: "race",
    name: "Fork and Race",
    description: "Parallel fork-and-race scorecard stage view",
    kind: FeatureKind::StageView,
    commands: &[FeatureCommandSpec {
        name: "race",
        aliases: &[],
        description: "Launch fork-and-race or open Race Scorecard",
    }],
    keybinds: &[
        FeatureKeybindSpec {
            action_id: "move_up",
            scope: KeyScope::FeatureView(FeatureId::ForkAndRace),
            default_chords: &["k", "up"],
            description: "Select previous racer slot",
        },
        FeatureKeybindSpec {
            action_id: "move_down",
            scope: KeyScope::FeatureView(FeatureId::ForkAndRace),
            default_chords: &["j", "down"],
            description: "Select next racer slot",
        },
        FeatureKeybindSpec {
            action_id: "jump_top",
            scope: KeyScope::FeatureView(FeatureId::ForkAndRace),
            default_chords: &["home"],
            description: "Jump to first racer slot",
        },
        FeatureKeybindSpec {
            action_id: "jump_bottom",
            scope: KeyScope::FeatureView(FeatureId::ForkAndRace),
            default_chords: &["end"],
            description: "Jump to last racer slot",
        },
        FeatureKeybindSpec {
            action_id: "scroll_half_up",
            scope: KeyScope::FeatureView(FeatureId::ForkAndRace),
            default_chords: &["pageup", "ctrl+u"],
            description: "Scroll scorecard half-page up",
        },
        FeatureKeybindSpec {
            action_id: "scroll_half_down",
            scope: KeyScope::FeatureView(FeatureId::ForkAndRace),
            default_chords: &["pagedown", "ctrl+d"],
            description: "Scroll scorecard half-page down",
        },
        FeatureKeybindSpec {
            action_id: "scroll_page_up",
            scope: KeyScope::FeatureView(FeatureId::ForkAndRace),
            default_chords: &["ctrl+b"],
            description: "Scroll scorecard full page up",
        },
        FeatureKeybindSpec {
            action_id: "scroll_page_down",
            scope: KeyScope::FeatureView(FeatureId::ForkAndRace),
            default_chords: &["ctrl+f"],
            description: "Scroll scorecard full page down",
        },
        FeatureKeybindSpec {
            action_id: "jump_racer",
            scope: KeyScope::FeatureView(FeatureId::ForkAndRace),
            default_chords: &["enter"],
            description: "Jump to selected racer transcript",
        },
        FeatureKeybindSpec {
            action_id: "open_diff",
            scope: KeyScope::FeatureView(FeatureId::ForkAndRace),
            default_chords: &["d"],
            description: "Open worktree diff for selected racer",
        },
        FeatureKeybindSpec {
            action_id: "open_trace",
            scope: KeyScope::FeatureView(FeatureId::ForkAndRace),
            default_chords: &["t"],
            description: "Open execution trace for selected racer",
        },
        FeatureKeybindSpec {
            action_id: "preflight",
            scope: KeyScope::FeatureView(FeatureId::ForkAndRace),
            default_chords: &["r"],
            description: "Run apply preflight check for selected racer",
        },
        FeatureKeybindSpec {
            action_id: "arm_apply",
            scope: KeyScope::FeatureView(FeatureId::ForkAndRace),
            default_chords: &["a"],
            description: "Arm apply resolution for selected racer",
        },
        FeatureKeybindSpec {
            action_id: "arm_adopt",
            scope: KeyScope::FeatureView(FeatureId::ForkAndRace),
            default_chords: &["o"],
            description: "Arm adopt worktree resolution for selected racer",
        },
        FeatureKeybindSpec {
            action_id: "arm_keep",
            scope: KeyScope::FeatureView(FeatureId::ForkAndRace),
            default_chords: &["s"],
            description: "Arm keep all racer branches resolution",
        },
        FeatureKeybindSpec {
            action_id: "arm_cancel",
            scope: KeyScope::FeatureView(FeatureId::ForkAndRace),
            default_chords: &["x"],
            description: "Arm race cancellation",
        },
        FeatureKeybindSpec {
            action_id: "confirm_armed",
            scope: KeyScope::FeatureView(FeatureId::ForkAndRace),
            default_chords: &["y"],
            description: "Confirm armed race action",
        },
        FeatureKeybindSpec {
            action_id: "disarm",
            scope: KeyScope::FeatureView(FeatureId::ForkAndRace),
            default_chords: &["n"],
            description: "Disarm pending race action",
        },
        FeatureKeybindSpec {
            action_id: "close",
            scope: KeyScope::FeatureView(FeatureId::ForkAndRace),
            default_chords: &["q", "esc"],
            description: "Close race scorecard",
        },
    ],
};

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

    pub fn apply_layout(
        &mut self,
        max_scroll: Option<usize>,
        scroll_y: usize,
        hit_map: Vec<RaceHitRow>,
    ) {
        let Some(max_scroll) = max_scroll else {
            return;
        };
        self.max_scroll = max_scroll;
        self.scroll_y = scroll_y.min(max_scroll);
        self.hit_map = hit_map;
        self.ensure_selected_visible = false;
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RaceHostIntent {
    JumpToRacer {
        thread_id: String,
    },
    OpenWorktreeDiff {
        thread_id: String,
        worktree_path: Option<String>,
        branch_name: Option<String>,
    },
    OpenTraceInspector {
        thread_id: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SelectedRacerContext {
    race_id: RaceId,
    is_terminal: bool,
    thread_id: String,
    worktree_path: Option<String>,
    branch_name: Option<String>,
    preflight: Option<RaceApplyPreflight>,
}

pub fn sort_races_newest_first(races: &mut [RaceSnapshot]) {
    races.sort_by(|a, b| {
        b.created_at_ms
            .cmp(&a.created_at_ms)
            .then_with(|| b.id.cmp(&a.id))
    });
}

pub fn sync_scorecard_selection(state: &mut RaceScorecardState, races: &[RaceSnapshot]) {
    let Some((racer_count, is_terminal)) = races
        .iter()
        .find(|r| r.id == state.race_id)
        .map(|r| (r.racers.len(), r.status.is_terminal()))
    else {
        return;
    };
    if racer_count == 0 {
        state.selected_slot = 0;
        state.armed_action = None;
    } else {
        state.selected_slot = state.selected_slot.min(racer_count - 1);
    }
    if is_terminal {
        state.armed_action = None;
    }
}

pub fn resolve_target_race_id(
    races: &[RaceSnapshot],
    active_thread_id: &str,
    explicit: Option<RaceId>,
) -> Option<RaceId> {
    if let Some(id) = explicit {
        return races.iter().find(|r| r.id == id).map(|r| r.id);
    }
    races
        .iter()
        .find(|r| {
            r.parent_thread_id.to_string() == active_thread_id
                || r.racers
                    .iter()
                    .any(|rc| rc.thread_id.to_string() == active_thread_id)
        })
        .or_else(|| races.first())
        .map(|r| r.id)
}

fn selected_racer_context(
    state: &RaceScorecardState,
    race: Option<&RaceSnapshot>,
) -> Option<SelectedRacerContext> {
    let race = race.filter(|r| r.id == state.race_id)?;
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

pub fn move_race_slot(
    state: &mut RaceScorecardState,
    race: Option<&RaceSnapshot>,
    target_slot: usize,
) {
    let count = race.map_or(0, |r| r.racers.len());
    if count == 0 {
        state.selected_slot = 0;
        state.armed_action = None;
        return;
    }
    let clamped = target_slot.min(count - 1);
    if clamped != state.selected_slot {
        state.armed_action = None;
    }
    state.selected_slot = clamped;
    state.ensure_selected_visible = true;
}

fn set_armed_action(
    state: &mut RaceScorecardState,
    race_id: RaceId,
    winner_thread_id: String,
    mode: RaceResolutionMode,
    requires_dirty_override: bool,
) {
    state.armed_action = Some(ArmedRaceAction {
        race_id,
        winner_thread_id,
        mode,
        allow_dirty_target: false,
        requires_dirty_override,
    });
}

pub fn arm_race_resolution(
    state: &mut RaceScorecardState,
    race_id: RaceId,
    winner_thread_id: String,
    mode: RaceResolutionMode,
    preflight: Option<RaceApplyPreflight>,
) -> Vec<HostEffect> {
    if mode == RaceResolutionMode::Apply {
        match preflight {
            Some(RaceApplyPreflight::DirtyTarget { dirty_files }) => {
                set_armed_action(state, race_id, winner_thread_id, mode, true);
                return vec![HostEffect::ShowNotice {
                    kind: NoticeKind::Warning,
                    message: format!(
                        "Target workspace has {dirty_files} dirty file(s) — press y to arm dirty override (or clean target first)"
                    ),
                    detail: None,
                }];
            }
            Some(RaceApplyPreflight::Unsupported { reason }) => {
                return vec![HostEffect::ShowNotice {
                    kind: NoticeKind::Warning,
                    message: format!(
                        "Apply unavailable ({reason}) — use o to adopt or s to keep"
                    ),
                    detail: None,
                }];
            }
            Some(RaceApplyPreflight::Conflicts { files }) => {
                set_armed_action(state, race_id, winner_thread_id, mode, false);
                return vec![HostEffect::ShowNotice {
                    kind: NoticeKind::Warning,
                    message: format!(
                        "Apply armed ({} file conflict(s) detected) — press y to confirm or n/Esc to cancel",
                        files.len()
                    ),
                    detail: None,
                }];
            }
            Some(RaceApplyPreflight::Clean) | None => {}
        }
    }

    set_armed_action(state, race_id, winner_thread_id, mode, false);
    let (kind, msg) = match mode {
        RaceResolutionMode::Apply => (
            NoticeKind::Info,
            "Apply winner armed — press y to confirm or n/Esc to cancel",
        ),
        RaceResolutionMode::Adopt => (
            NoticeKind::Info,
            "Adopt winner worktree armed — press y to confirm or n/Esc to cancel",
        ),
        RaceResolutionMode::Keep => (
            NoticeKind::Info,
            "Keep all racer branches armed — press y to confirm or n/Esc to cancel",
        ),
        RaceResolutionMode::Discard => (
            NoticeKind::Warning,
            "Cancel race armed — press y to confirm or n/Esc to cancel",
        ),
    };
    vec![HostEffect::ShowNotice {
        kind,
        message: msg.to_string(),
        detail: None,
    }]
}

pub fn confirm_armed_race_action(state: &mut RaceScorecardState) -> Vec<HostEffect> {
    let needs_second_confirm = state
        .armed_action
        .as_ref()
        .is_some_and(|a| a.requires_dirty_override && !a.allow_dirty_target);

    if needs_second_confirm {
        if let Some(armed) = state.armed_action.as_mut() {
            armed.allow_dirty_target = true;
        }
        return vec![HostEffect::ShowNotice {
            kind: NoticeKind::Warning,
            message: "Dirty override armed — press y again to force apply over dirty target, or n/Esc to cancel".to_string(),
            detail: None,
        }];
    }

    let Some(armed) = state.armed_action.take() else {
        return Vec::new();
    };

    if armed.mode == RaceResolutionMode::Discard {
        vec![
            HostEffect::QueueAction(AppAction::CancelRace {
                race_id: armed.race_id,
            }),
            HostEffect::ShowNotice {
                kind: NoticeKind::Info,
                message: "Cancelling race...".to_string(),
                detail: None,
            },
        ]
    } else {
        let prune_losers = matches!(
            armed.mode,
            RaceResolutionMode::Adopt | RaceResolutionMode::Apply
        );
        let msg = format!("Resolving race ({})...", armed.mode);
        vec![
            HostEffect::QueueAction(AppAction::ResolveRaceWinner {
                race_id: armed.race_id,
                winner_thread_id: armed.winner_thread_id,
                mode: armed.mode,
                allow_dirty_target: armed.allow_dirty_target,
                prune_losers,
            }),
            HostEffect::ShowNotice {
                kind: NoticeKind::Info,
                message: msg,
                detail: None,
            },
        ]
    }
}

fn effects_for_intent(intent: &RaceHostIntent) -> Vec<HostEffect> {
    match intent {
        RaceHostIntent::JumpToRacer { thread_id } => vec![
            HostEffect::SwitchThread(thread_id.clone()),
            HostEffect::CloseSelf,
            HostEffect::SyncFocusOut,
        ],
        RaceHostIntent::OpenWorktreeDiff {
            thread_id,
            worktree_path,
            ..
        } => {
            let mut effects = vec![HostEffect::SwitchThread(thread_id.clone())];
            if let Some(path) = worktree_path
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                effects.push(HostEffect::QueueAction(AppAction::FetchWorktreeDiff {
                    path: path.to_string(),
                }));
            }
            effects.push(HostEffect::CloseSelf);
            effects.push(HostEffect::SyncFocusOut);
            effects
        }
        RaceHostIntent::OpenTraceInspector { thread_id } => vec![
            HostEffect::SwitchThread(thread_id.clone()),
            HostEffect::OpenFeature(FeatureId::TraceInspector),
            HostEffect::CloseSelf,
            HostEffect::SyncFocusOut,
        ],
    }
}

pub fn dispatch_scorecard_key(
    state: &mut RaceScorecardState,
    race: Option<&RaceSnapshot>,
    key: KeyEvent,
    host: &HostView<'_>,
) -> (FeatureEventOutcome, Option<RaceHostIntent>) {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    let shift = key.modifiers.contains(KeyModifiers::SHIFT);
    let no_ctrl_alt = !ctrl && !alt;

    if key.code == KeyCode::Esc && no_ctrl_alt {
        let mut effects = Vec::new();
        if state.armed_action.take().is_some() {
            effects.push(HostEffect::ShowNotice {
                kind: NoticeKind::Info,
                message: "Race action disarmed".to_string(),
                detail: None,
            });
        } else if host.has_pane_selection {
            effects.push(HostEffect::ClearPaneSelection);
        } else {
            effects.push(HostEffect::CloseSelf);
        }
        effects.push(HostEffect::SyncFocusOut);
        return (FeatureEventOutcome::handled(effects), None);
    }
    if key.code == KeyCode::Char('n') && no_ctrl_alt && !shift {
        let mut effects = Vec::new();
        if state.armed_action.take().is_some() {
            effects.push(HostEffect::ShowNotice {
                kind: NoticeKind::Info,
                message: "Race action disarmed".to_string(),
                detail: None,
            });
        }
        effects.push(HostEffect::SyncFocusOut);
        return (FeatureEventOutcome::handled(effects), None);
    }
    if key.code == KeyCode::Char('q') && no_ctrl_alt && !shift {
        return (
            FeatureEventOutcome::handled(vec![HostEffect::CloseSelf, HostEffect::SyncFocusOut]),
            None,
        );
    }

    let mut effects = Vec::new();
    match (key.code, ctrl, alt, shift) {
        (KeyCode::PageUp, false, false, false) | (KeyCode::Char('u' | 'U'), true, false, _) => {
            state.scroll_up(host.half_page_lines);
        }
        (KeyCode::PageDown, false, false, false) | (KeyCode::Char('d' | 'D'), true, false, _) => {
            state.scroll_down(host.half_page_lines);
        }
        (KeyCode::Char('b' | 'B'), true, false, _) => {
            state.scroll_up(host.full_page_lines);
        }
        (KeyCode::Char('f' | 'F'), true, false, _) => {
            state.scroll_down(host.full_page_lines);
        }
        (KeyCode::Up, false, false, false) | (KeyCode::Char('k'), false, false, false) => {
            let target = state.selected_slot.saturating_sub(1);
            move_race_slot(state, race, target);
        }
        (KeyCode::Down, false, false, false) | (KeyCode::Char('j'), false, false, false) => {
            let target = state.selected_slot.saturating_add(1);
            move_race_slot(state, race, target);
        }
        (KeyCode::Home, false, false, false) => {
            move_race_slot(state, race, 0);
        }
        (KeyCode::End, false, false, false) => {
            let last = race.map_or(0, |r| r.racers.len().saturating_sub(1));
            move_race_slot(state, race, last);
        }
        (KeyCode::Enter, false, false, false) => {
            if let Some(ctx) = selected_racer_context(state, race) {
                let intent = RaceHostIntent::JumpToRacer {
                    thread_id: ctx.thread_id,
                };
                return (
                    FeatureEventOutcome::handled(effects_for_intent(&intent)),
                    Some(intent),
                );
            }
            return (FeatureEventOutcome::handled_empty(), None);
        }
        (KeyCode::Char('d'), false, false, false) => {
            if let Some(ctx) = selected_racer_context(state, race) {
                let intent = RaceHostIntent::OpenWorktreeDiff {
                    thread_id: ctx.thread_id,
                    worktree_path: ctx.worktree_path,
                    branch_name: ctx.branch_name,
                };
                return (
                    FeatureEventOutcome::handled(effects_for_intent(&intent)),
                    Some(intent),
                );
            }
            return (FeatureEventOutcome::handled_empty(), None);
        }
        (KeyCode::Char('t'), false, false, false) => {
            if let Some(ctx) = selected_racer_context(state, race) {
                let intent = RaceHostIntent::OpenTraceInspector {
                    thread_id: ctx.thread_id,
                };
                return (
                    FeatureEventOutcome::handled(effects_for_intent(&intent)),
                    Some(intent),
                );
            }
            return (FeatureEventOutcome::handled_empty(), None);
        }
        (KeyCode::Char('r'), false, false, false) => {
            if let Some(ctx) = selected_racer_context(state, race) {
                effects.push(HostEffect::QueueAction(AppAction::PreflightRaceWinner {
                    race_id: ctx.race_id,
                    winner_thread_id: ctx.thread_id,
                }));
                effects.push(HostEffect::ShowNotice {
                    kind: NoticeKind::Info,
                    message: "Checking apply preflight...".to_string(),
                    detail: None,
                });
            }
        }
        (KeyCode::Char(c @ ('a' | 'o' | 's' | 'x')), false, false, false) => {
            if let Some(ctx) = selected_racer_context(state, race) {
                if ctx.is_terminal {
                    let msg = if c == 'x' {
                        "Race is already finished"
                    } else {
                        "Race is already resolved"
                    };
                    effects.push(HostEffect::ShowNotice {
                        kind: NoticeKind::Warning,
                        message: msg.to_string(),
                        detail: None,
                    });
                } else {
                    let (mode, preflight_arg) = match c {
                        'a' => (RaceResolutionMode::Apply, ctx.preflight),
                        'o' => (RaceResolutionMode::Adopt, None),
                        's' => (RaceResolutionMode::Keep, None),
                        _ => (RaceResolutionMode::Discard, None),
                    };
                    effects.extend(arm_race_resolution(
                        state,
                        ctx.race_id,
                        ctx.thread_id,
                        mode,
                        preflight_arg,
                    ));
                }
            }
        }
        (KeyCode::Char('y'), false, false, false) => {
            effects.extend(confirm_armed_race_action(state));
        }
        _ => return (FeatureEventOutcome::unhandled(), None),
    }
    effects.push(HostEffect::SyncFocusOut);
    (FeatureEventOutcome::handled(effects), None)
}

pub fn handle_scorecard_key(
    state: &mut RaceScorecardState,
    race: Option<&RaceSnapshot>,
    key: KeyEvent,
    host: &HostView<'_>,
) -> FeatureEventOutcome {
    dispatch_scorecard_key(state, race, key, host).0
}

pub fn dispatch_scorecard_press(
    state: &mut RaceScorecardState,
    race: Option<&RaceSnapshot>,
    pos: Position,
) -> (FeatureEventOutcome, Option<RaceHostIntent>) {
    let Some((hit_slot, hit_tid)) = state
        .hit_map
        .iter()
        .find(|h| h.screen_y == pos.y)
        .map(|h| (h.slot, h.thread_id.clone()))
    else {
        return (
            FeatureEventOutcome::with_effect(HostEffect::ClearPaneSelection),
            None,
        );
    };

    let is_double_click = state.last_clicked_slot.is_some_and(|(prev_slot, prev_at)| {
        prev_slot == hit_slot && prev_at.elapsed() <= RACE_DOUBLE_CLICK_WINDOW
    });

    move_race_slot(state, race, hit_slot);
    state.last_clicked_slot = Some((hit_slot, Instant::now()));

    if is_double_click {
        let intent = RaceHostIntent::JumpToRacer { thread_id: hit_tid };
        return (
            FeatureEventOutcome::handled(effects_for_intent(&intent)),
            Some(intent),
        );
    }

    (FeatureEventOutcome::handled_empty(), None)
}

pub fn handle_scorecard_press(
    state: &mut RaceScorecardState,
    race: Option<&RaceSnapshot>,
    pos: Position,
) -> FeatureEventOutcome {
    dispatch_scorecard_press(state, race, pos).0
}

#[derive(Debug, Default)]
pub struct RaceFeature {
    state: Option<RaceScorecardState>,
    races: Vec<RaceSnapshot>,
    tick_count: u64,
}

impl RaceFeature {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn open(&mut self, race_id: Option<RaceId>, active_thread_id: &str) -> bool {
        let Some(target_id) = resolve_target_race_id(&self.races, active_thread_id, race_id) else {
            return false;
        };
        let mut state = RaceScorecardState::new(target_id);
        sync_scorecard_selection(&mut state, &self.races);
        self.state = Some(state);
        true
    }

    pub fn set_races(&mut self, mut races: Vec<RaceSnapshot>) {
        sort_races_newest_first(&mut races);
        self.races = races;
        if let Some(ref mut state) = self.state {
            if !self.races.iter().any(|r| r.id == state.race_id) {
                self.state = None;
                return;
            }
            sync_scorecard_selection(state, &self.races);
        }
    }

    pub fn upsert_race(&mut self, race: RaceSnapshot) {
        if let Some(existing) = self.races.iter_mut().find(|r| r.id == race.id) {
            *existing = race;
        } else {
            self.races.push(race);
        }
        sort_races_newest_first(&mut self.races);
        if let Some(ref mut state) = self.state {
            sync_scorecard_selection(state, &self.races);
        }
    }

    pub fn set_tick_count(&mut self, tick_count: u64) {
        self.tick_count = tick_count;
    }

    pub fn apply_layout(
        &mut self,
        max_scroll: Option<usize>,
        scroll_y: usize,
        hit_map: Vec<RaceHitRow>,
    ) {
        if let Some(ref mut state) = self.state {
            state.apply_layout(max_scroll, scroll_y, hit_map);
        }
    }

    pub fn state(&self) -> Option<&RaceScorecardState> {
        self.state.as_ref()
    }

    pub fn state_mut(&mut self) -> Option<&mut RaceScorecardState> {
        self.state.as_mut()
    }

    pub fn races(&self) -> &[RaceSnapshot] {
        &self.races
    }

    pub fn active_race(&self) -> Option<&RaceSnapshot> {
        let state = self.state.as_ref()?;
        self.races.iter().find(|r| r.id == state.race_id)
    }
}

impl StageFeatureComponent for RaceFeature {
    fn descriptor(&self) -> &'static FeatureDescriptor {
        &RACE_DESCRIPTOR
    }

    fn is_active(&self) -> bool {
        self.state.is_some()
    }

    fn close(&mut self) -> Vec<HostEffect> {
        if self.state.take().is_none() {
            return Vec::new();
        }
        vec![
            HostEffect::ClearPaneSelection,
            HostEffect::ResetFocusToComposer,
            HostEffect::SyncFocusOut,
        ]
    }

    fn on_key(&mut self, key: KeyEvent, host: &HostView<'_>) -> FeatureEventOutcome {
        let Some(ref mut state) = self.state else {
            return FeatureEventOutcome::unhandled();
        };
        let race = self.races.iter().find(|r| r.id == state.race_id);
        let outcome = handle_scorecard_key(state, race, key, host);
        if outcome
            .effects
            .iter()
            .any(|effect| matches!(effect, HostEffect::CloseSelf))
        {
            self.state = None;
        }
        outcome
    }

    fn on_mouse(&mut self, mouse: MouseEvent, _host: &HostView<'_>) -> FeatureEventOutcome {
        let Some(ref mut state) = self.state else {
            return FeatureEventOutcome::unhandled();
        };
        let race = self.races.iter().find(|r| r.id == state.race_id);
        let outcome = match mouse.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                handle_scorecard_press(state, race, Position::new(mouse.column, mouse.row))
            }
            MouseEventKind::ScrollUp => {
                state.scroll_up(3);
                FeatureEventOutcome::handled_empty()
            }
            MouseEventKind::ScrollDown => {
                state.scroll_down(3);
                FeatureEventOutcome::handled_empty()
            }
            _ => FeatureEventOutcome::unhandled(),
        };
        if outcome
            .effects
            .iter()
            .any(|effect| matches!(effect, HostEffect::CloseSelf))
        {
            self.state = None;
        }
        outcome
    }

    fn render(&mut self, f: &mut Frame<'_>, area: Rect, host: &HostView<'_>) {
        let Some(ref mut state) = self.state else {
            return;
        };
        let race = self.races.iter().find(|r| r.id == state.race_id);
        let pane_focused = !host.is_split || host.stage_focused;
        let res = render_race_scorecard_with_snapshot(
            f,
            area,
            race,
            state,
            Borders::ALL,
            pane_focused,
            None,
            self.tick_count,
            now_epoch_ms(),
            host.theme,
        );
        if res.inner_rect.is_some() {
            state.apply_layout(Some(res.max_scroll), res.scroll_y, res.hit_map);
        }
    }
}
