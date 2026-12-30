use std::collections::{BTreeSet, HashMap, VecDeque};
use std::sync::Arc;

use ratatui::text::Line;

use crate::engine_port::{PtyScreenSnapshot, SubagentTranscriptEntry, SubagentTranscriptSnapshot};
use crate::markdown::LineMeta;
use crate::render::{QueuedStripHitMap, SettingsModalHitMap, SideQuestionModalHitMap};
use crate::selection::{PaneRects, PaneSelection};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
pub enum FocusedPane {
    Tree,
    Transcript,
    #[default]
    Composer,
    Terminal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FocusDirection {
    Forward,
    Backward,
}

#[allow(non_upper_case_globals)]
impl FocusedPane {
    pub const Sidebar: Self = Self::Tree;
    pub const Stream: Self = Self::Transcript;
    pub const Chat: Self = Self::Transcript;
    pub const Sessions: Self = Self::Tree;
    pub const Workspace: Self = Self::Tree;
    pub const Output: Self = Self::Transcript;

    pub fn next(&self, direction: FocusDirection) -> Self {
        match direction {
            FocusDirection::Forward => match self {
                Self::Tree => Self::Transcript,
                Self::Transcript => Self::Composer,
                Self::Composer => Self::Tree,
                Self::Terminal => Self::Tree,
            },
            FocusDirection::Backward => match self {
                Self::Tree => Self::Composer,
                Self::Composer => Self::Transcript,
                Self::Transcript => Self::Tree,
                Self::Terminal => Self::Tree,
            },
        }
    }

    pub fn prev(&self) -> Self {
        match self {
            Self::Tree => Self::Composer,
            Self::Composer => Self::Transcript,
            Self::Transcript => Self::Tree,
            Self::Terminal => Self::Tree,
        }
    }
}

impl From<crate::focus::PaneFocus> for FocusedPane {
    fn from(p: crate::focus::PaneFocus) -> Self {
        match p {
            crate::focus::PaneFocus::Composer => Self::Composer,
            crate::focus::PaneFocus::Sidebar | crate::focus::PaneFocus::Sessions => Self::Tree,
            crate::focus::PaneFocus::Transcript | crate::focus::PaneFocus::Chat => Self::Transcript,
        }
    }
}

impl PartialEq<crate::focus::PaneFocus> for FocusedPane {
    fn eq(&self, other: &crate::focus::PaneFocus) -> bool {
        let other_fp: FocusedPane = (*other).into();
        *self == other_fp
    }
}

impl PartialEq<FocusedPane> for crate::focus::PaneFocus {
    fn eq(&self, other: &FocusedPane) -> bool {
        let self_fp: FocusedPane = (*self).into();
        self_fp == *other
    }
}

pub type FocusPane = FocusedPane;
pub type PaneFocus = FocusedPane;

pub type PendingSubagentDelta = (u64, Vec<SubagentTranscriptEntry>, bool);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenamePromptState {
    pub thread_id: String,
    pub buffer: String,
    pub cursor: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PasteModalTag {
    None,
    Palette,
    SettingsColorInput,
    SessionPicker,
    QuickSwitcher,
    HelpFilter,
    SideQuestion,
    RaceLaunch,
    ConfigPicker,
    AgentPicker,
    RenamePrompt,
    WorktreeFilter,
    TranscriptSearch,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PasteTarget {
    pub target_thread_id: String,
    pub target_pane: FocusedPane,
    pub modal_tag: PasteModalTag,
    pub generation: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SubagentInspectorScroll {
    pub scroll_y: usize,
    pub max_scroll: usize,
    pub auto_follow: bool,
}

impl Default for SubagentInspectorScroll {
    fn default() -> Self {
        Self {
            scroll_y: 0,
            max_scroll: 0,
            auto_follow: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InteractionState {
    pub focused_pane: FocusedPane,
    pub pending_g_prefix: bool,
    pub transcript_viewport_height: u16,
    pub terminal_pane_size: (u16, u16),
    pub last_frame_area: Option<ratatui::layout::Rect>,
    pub transcript_search: crate::search::TranscriptSearchState,
    pub pane_rects: PaneRects,
    pub last_transcript_scroll_y: usize,
    pub last_rendered_lines: Arc<Vec<Line<'static>>>,
    pub last_rendered_meta: Arc<Vec<LineMeta>>,
    pub pane_selection: Option<PaneSelection>,
    pub suppress_drag_until_up: bool,
    pub last_click_info: Option<(u64, u16, u16, u8)>,
    pub frozen_pty_snapshot: Option<(String, PtyScreenSnapshot)>,
    pub terminal_focused: bool,
    pub status_notice: Option<String>,
    pub last_copied_text: Option<String>,
    pub rename_prompt: Option<RenamePromptState>,
    pub rename_previous_focus: Option<FocusedPane>,
    pub settings_color_cursor: usize,
    pub settings_modal_hit_map: Option<SettingsModalHitMap>,
    pub side_question_modal_hit_map: Option<SideQuestionModalHitMap>,
    pub queued_strip_hit_map: Option<QueuedStripHitMap>,
    pub paste_context_generation: u64,
    pub last_observed_paste_context: Option<(String, FocusedPane, PasteModalTag)>,
    pub pending_paste_targets: VecDeque<PasteTarget>,
    pub expanded_subagent_groups: BTreeSet<String>,
    pub inspected_subagent: Option<(String, String)>,
    pub inspected_subagent_snapshot: Option<SubagentTranscriptSnapshot>,
    pub subagent_inspector_scroll: SubagentInspectorScroll,
    pub subagent_fetch_in_flight: Option<(String, String)>,
    pub subagent_transcript_seqs: HashMap<(String, String), u64>,
    pub subagent_transcript_generations: HashMap<(String, String), u64>,
    pub subagent_fetch_watermark: Option<((String, String), u64, u64)>,
    pub subagent_fetch_dispatch_seq: u64,
    pub subagent_fetch_in_flight_id: Option<((String, String), u64)>,
    pub subagent_latest_dispatch_ids: HashMap<(String, String), u64>,
    pub subagent_pending_deltas: HashMap<(String, String), Vec<PendingSubagentDelta>>,
    pub subagent_snapshot_is_provisional: bool,
    pub screen_link_overlay: Option<crate::terminal::ScreenLinkOverlay>,
    pub trace_inspector: Option<super::trace_inspector::TraceInspectorState>,
    pub stage_views: crate::stage_views::StageViewRegistry,
    pub control_tower: Option<super::control_tower::ControlTowerState>,
    pub inbox_items: Vec<grein_core::ReviewItem>,
    pub thread_last_activity_ms: HashMap<String, u64>,
    pub races: Vec<grein_core::RaceSnapshot>,
    pub race_scorecard: Option<super::race_scorecard::RaceScorecardState>,
    pub thread_snapshots: HashMap<String, Vec<grein_core::WorkspaceSnapshot>>,
    pub snapshots_timeline: Option<super::snapshots::SnapshotsTimelineState>,
}

impl Default for InteractionState {
    fn default() -> Self {
        Self {
            focused_pane: FocusedPane::Composer,
            pending_g_prefix: false,
            transcript_viewport_height: 0,
            terminal_pane_size: (0, 0),
            last_frame_area: None,
            transcript_search: crate::search::TranscriptSearchState::default(),
            pane_rects: PaneRects::default(),
            last_transcript_scroll_y: 0,
            last_rendered_lines: Arc::new(Vec::new()),
            last_rendered_meta: Arc::new(Vec::new()),
            pane_selection: None,
            suppress_drag_until_up: false,
            last_click_info: None,
            frozen_pty_snapshot: None,
            terminal_focused: true,
            status_notice: None,
            last_copied_text: None,
            rename_prompt: None,
            rename_previous_focus: None,
            settings_color_cursor: 0,
            settings_modal_hit_map: None,
            side_question_modal_hit_map: None,
            queued_strip_hit_map: None,
            paste_context_generation: 0,
            last_observed_paste_context: None,
            pending_paste_targets: VecDeque::new(),
            expanded_subagent_groups: BTreeSet::new(),
            inspected_subagent: None,
            inspected_subagent_snapshot: None,
            subagent_inspector_scroll: SubagentInspectorScroll::default(),
            subagent_fetch_in_flight: None,
            subagent_transcript_seqs: HashMap::new(),
            subagent_transcript_generations: HashMap::new(),
            subagent_fetch_watermark: None,
            subagent_fetch_dispatch_seq: 0,
            subagent_fetch_in_flight_id: None,
            subagent_latest_dispatch_ids: HashMap::new(),
            subagent_pending_deltas: HashMap::new(),
            subagent_snapshot_is_provisional: false,
            screen_link_overlay: None,
            trace_inspector: None,
            stage_views: crate::stage_views::StageViewRegistry::new(),
            control_tower: None,
            inbox_items: Vec::new(),
            thread_last_activity_ms: HashMap::new(),
            races: Vec::new(),
            race_scorecard: None,
            thread_snapshots: HashMap::new(),
            snapshots_timeline: None,
        }
    }
}
