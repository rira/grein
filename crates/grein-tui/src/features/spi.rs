use crossterm::event::{KeyEvent, MouseEvent};
use ratatui::layout::Rect;
use ratatui::Frame;

use crate::app::AppAction;
use crate::keymap::Keymap;
use crate::theme::ThemePalette;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum FeatureId {
    ControlTower,
    TraceInspector,
    ForkAndRace,
    TimeTravelSnapshots,
    SideQuestions,
}

impl FeatureId {
    pub const ALL: [Self; 5] = [
        Self::ControlTower,
        Self::TraceInspector,
        Self::ForkAndRace,
        Self::TimeTravelSnapshots,
        Self::SideQuestions,
    ];

    pub const fn slug(self) -> &'static str {
        match self {
            Self::ControlTower => "tower",
            Self::TraceInspector => "trace",
            Self::ForkAndRace => "race",
            Self::TimeTravelSnapshots => "snapshots",
            Self::SideQuestions => "side-questions",
        }
    }

    pub fn from_slug(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "tower" | "control_tower" | "control-tower" | "dashboard" | "fleet" => {
                Some(Self::ControlTower)
            }
            "trace" | "trace_inspector" | "trace-inspector" | "waterfall" => {
                Some(Self::TraceInspector)
            }
            "race" | "fork_and_race" | "fork-and-race" | "race_scorecard" | "race-scorecard"
            | "scorecard" => Some(Self::ForkAndRace),
            "snapshots"
            | "snapshot"
            | "snaps"
            | "time_travel"
            | "time-travel"
            | "time_travel_snapshots"
            | "time-travel-snapshots"
            | "checkpoint"
            | "checkpoints"
            | "timeline"
            | "rewind" => Some(Self::TimeTravelSnapshots),
            "side-questions" | "side_questions" | "side-question" | "side_question"
            | "sidequestions" | "btw" | "ask" => Some(Self::SideQuestions),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FeatureKind {
    StageView,
    Modal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum KeyScope {
    Global,
    Write,
    Manage,
    FeatureView(FeatureId),
}

impl KeyScope {
    pub const fn conflicts_with(self, other: KeyScope) -> bool {
        match (self, other) {
            (Self::Global, _) | (_, Self::Global) => true,
            (Self::Write, Self::Write) | (Self::Manage, Self::Manage) => true,
            (Self::FeatureView(a), Self::FeatureView(b)) => (a as u8) == (b as u8),
            _ => false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FeatureKeybindSpec {
    pub action_id: &'static str,
    pub scope: KeyScope,
    pub default_chords: &'static [&'static str],
    pub description: &'static str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FeatureCommandSpec {
    pub name: &'static str,
    pub aliases: &'static [&'static str],
    pub description: &'static str,
}

impl FeatureCommandSpec {
    pub fn matches(&self, raw_cmd: &str) -> bool {
        let normalized = raw_cmd.trim().trim_start_matches(['/', ':']);
        if normalized.is_empty() {
            return false;
        }
        self.name.eq_ignore_ascii_case(normalized)
            || self
                .aliases
                .iter()
                .any(|alias| alias.eq_ignore_ascii_case(normalized))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FeatureDescriptor {
    pub id: FeatureId,
    pub slug: &'static str,
    pub name: &'static str,
    pub description: &'static str,
    pub kind: FeatureKind,
    pub commands: &'static [FeatureCommandSpec],
    pub keybinds: &'static [FeatureKeybindSpec],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HostView<'a> {
    pub active_thread_id: &'a str,
    pub active_is_group: bool,
    pub active_is_terminal: bool,
    pub is_split: bool,
    pub stage_focused: bool,
    pub has_active_modal: bool,
    pub has_pane_selection: bool,
    pub has_copyable_selection: bool,
    pub theme: &'a ThemePalette,
    pub keymap: &'a Keymap,
    pub half_page_lines: usize,
    pub full_page_lines: usize,
    pub last_frame_area: Option<Rect>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum NoticeKind {
    #[default]
    Info,
    Success,
    Warning,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostEffect {
    QueueAction(AppAction),
    SwitchThread(String),
    ShowNotice {
        kind: NoticeKind,
        message: String,
        detail: Option<String>,
    },
    OpenFeature(FeatureId),
    CloseSelf,
    ClearPaneSelection,
    CopyActiveSelection,
    CopyText {
        label: &'static str,
        text: String,
    },
    PasteFromClipboard,
    SyncFocusOut,
    ResetFocusToComposer,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FeatureEventOutcome {
    pub handled: bool,
    pub effects: Vec<HostEffect>,
}

impl FeatureEventOutcome {
    pub fn handled(effects: Vec<HostEffect>) -> Self {
        Self {
            handled: true,
            effects,
        }
    }

    pub fn handled_empty() -> Self {
        Self {
            handled: true,
            effects: Vec::new(),
        }
    }

    pub fn with_effect(effect: HostEffect) -> Self {
        Self {
            handled: true,
            effects: vec![effect],
        }
    }

    pub fn unhandled() -> Self {
        Self {
            handled: false,
            effects: Vec::new(),
        }
    }
}

pub trait ModalFeatureComponent: Send {
    fn descriptor(&self) -> &'static FeatureDescriptor;
    fn is_active(&self) -> bool;
    fn close(&mut self) -> Vec<HostEffect>;
    fn on_key(&mut self, key: KeyEvent, host: &HostView<'_>) -> FeatureEventOutcome;
    fn on_mouse(&mut self, mouse: MouseEvent, host: &HostView<'_>) -> FeatureEventOutcome;
    fn render(&mut self, f: &mut Frame<'_>, area: Rect, host: &HostView<'_>);
}

pub trait StageFeatureComponent: Send {
    fn descriptor(&self) -> &'static FeatureDescriptor;
    fn is_active(&self) -> bool;
    fn close(&mut self) -> Vec<HostEffect>;
    fn on_key(&mut self, key: KeyEvent, host: &HostView<'_>) -> FeatureEventOutcome;
    fn on_mouse(&mut self, mouse: MouseEvent, host: &HostView<'_>) -> FeatureEventOutcome;
    fn render(&mut self, f: &mut Frame<'_>, area: Rect, host: &HostView<'_>);
}
