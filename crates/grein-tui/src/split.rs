use std::sync::Arc;

use ratatui::layout::{Constraint, Direction, Layout, Position, Rect};
use ratatui::text::Line;

use crate::markdown::LineMeta;

pub const MAX_PINNED_PANES: usize = 3;

pub type ThreadId = String;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub enum SlotId {
    #[default]
    Slot1,
    Slot2,
    Slot3,
    Slot4,
}

impl SlotId {
    pub const fn index(self) -> usize {
        match self {
            Self::Slot1 => 0,
            Self::Slot2 => 1,
            Self::Slot3 => 2,
            Self::Slot4 => 3,
        }
    }

    pub const fn number(self) -> usize {
        self.index() + 1
    }

    pub const fn from_index(index: usize) -> Option<Self> {
        match index {
            0 => Some(Self::Slot1),
            1 => Some(Self::Slot2),
            2 => Some(Self::Slot3),
            3 => Some(Self::Slot4),
            _ => None,
        }
    }

    pub const fn from_number(number: usize) -> Option<Self> {
        if number == 0 {
            None
        } else {
            Self::from_index(number - 1)
        }
    }

    pub const fn short_label(self) -> &'static str {
        match self {
            Self::Slot1 => "1",
            Self::Slot2 => "2",
            Self::Slot3 => "3",
            Self::Slot4 => "4",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SplitDirection {
    Left,
    Right,
    Up,
    Down,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
pub enum SplitLayout {
    #[default]
    Single,
    TwoEqual,
    ThreeLeftOneRightTwo,
    ThreeLeftTwoRightOne,
    FourGrid,
}

impl SplitLayout {
    pub const fn pane_count(self) -> usize {
        match self {
            Self::Single => 1,
            Self::TwoEqual => 2,
            Self::ThreeLeftOneRightTwo | Self::ThreeLeftTwoRightOne => 3,
            Self::FourGrid => 4,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Single => "1 pane",
            Self::TwoEqual => "2 panes (1+1)",
            Self::ThreeLeftOneRightTwo => "3 panes (1+2)",
            Self::ThreeLeftTwoRightOne => "3 panes (2+1)",
            Self::FourGrid => "4 panes (2x2)",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum SlotTarget {
    Pinned(ThreadId),
    Stage,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SlotAssignment {
    pub layout: SplitLayout,
    pub pin_slot: usize,
    pub stage_slot: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SplitPaneSlot {
    pub slot_id: SlotId,
    pub slot_index: usize,
    pub label: String,
    pub rect: Rect,
    pub thread_id: Option<ThreadId>,
    pub is_pinned: bool,
    pub is_focused: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PinSlotOption {
    pub slot_id: SlotId,
    pub digit: u8,
    pub title: String,
    pub description: String,
    pub ascii_preview: Vec<String>,
    pub assignment: SlotAssignment,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PinSlotPickerModal {
    pub target_thread_id: ThreadId,
    pub target_title: String,
    pub current_pinned_count: usize,
    pub options: Vec<PinSlotOption>,
    pub selected_index: usize,
}

impl PinSlotPickerModal {
    pub fn for_split(
        split: &SplitState,
        target_thread_id: impl Into<String>,
        target_title: impl Into<String>,
    ) -> Self {
        let current_pinned_count = split.pinned.len().min(MAX_PINNED_PANES - 1);
        let (options, default_idx) = match current_pinned_count {
            0 => (
                vec![
                    PinSlotOption {
                        slot_id: SlotId::Slot1,
                        digit: 1,
                        title: "Left (Pin | Stage)".to_string(),
                        description: "Pin on left 50%, Active Stage on right 50%".to_string(),
                        ascii_preview: vec![
                            "┌──────┬──────┐".to_string(),
                            "│ NEW  │ STG  │".to_string(),
                            "└──────┴──────┘".to_string(),
                        ],
                        assignment: SlotAssignment {
                            layout: SplitLayout::TwoEqual,
                            pin_slot: 0,
                            stage_slot: 1,
                        },
                    },
                    PinSlotOption {
                        slot_id: SlotId::Slot2,
                        digit: 2,
                        title: "Right (Stage | Pin)".to_string(),
                        description: "Active Stage on left 50%, pin on right 50%".to_string(),
                        ascii_preview: vec![
                            "┌──────┬──────┐".to_string(),
                            "│ STG  │ NEW  │".to_string(),
                            "└──────┴──────┘".to_string(),
                        ],
                        assignment: SlotAssignment {
                            layout: SplitLayout::TwoEqual,
                            pin_slot: 1,
                            stage_slot: 0,
                        },
                    },
                ],
                0,
            ),
            1 => (
                vec![
                    PinSlotOption {
                        slot_id: SlotId::Slot1,
                        digit: 1,
                        title: "1+2 · Top-Right".to_string(),
                        description: "#1 left, new top-right, Stage bottom-right".to_string(),
                        ascii_preview: vec![
                            "┌──────┬──────┐".to_string(),
                            "│  #1  │ NEW  │".to_string(),
                            "│      ├──────┤".to_string(),
                            "│      │ STG  │".to_string(),
                            "└──────┴──────┘".to_string(),
                        ],
                        assignment: SlotAssignment {
                            layout: SplitLayout::ThreeLeftOneRightTwo,
                            pin_slot: 1,
                            stage_slot: 2,
                        },
                    },
                    PinSlotOption {
                        slot_id: SlotId::Slot2,
                        digit: 2,
                        title: "1+2 · Bottom-Right".to_string(),
                        description: "#1 left, Stage top-right, new bottom-right".to_string(),
                        ascii_preview: vec![
                            "┌──────┬──────┐".to_string(),
                            "│  #1  │ STG  │".to_string(),
                            "│      ├──────┤".to_string(),
                            "│      │ NEW  │".to_string(),
                            "└──────┴──────┘".to_string(),
                        ],
                        assignment: SlotAssignment {
                            layout: SplitLayout::ThreeLeftOneRightTwo,
                            pin_slot: 2,
                            stage_slot: 1,
                        },
                    },
                    PinSlotOption {
                        slot_id: SlotId::Slot3,
                        digit: 3,
                        title: "2+1 · Bottom-Left".to_string(),
                        description: "#1 top-left, new bottom-left, Stage right".to_string(),
                        ascii_preview: vec![
                            "┌──────┬──────┐".to_string(),
                            "│  #1  │      │".to_string(),
                            "├──────┤ STG  │".to_string(),
                            "│ NEW  │      │".to_string(),
                            "└──────┴──────┘".to_string(),
                        ],
                        assignment: SlotAssignment {
                            layout: SplitLayout::ThreeLeftTwoRightOne,
                            pin_slot: 1,
                            stage_slot: 2,
                        },
                    },
                    PinSlotOption {
                        slot_id: SlotId::Slot4,
                        digit: 4,
                        title: "2+1 · Right".to_string(),
                        description: "#1 top-left, Stage bottom-left, new right".to_string(),
                        ascii_preview: vec![
                            "┌──────┬──────┐".to_string(),
                            "│  #1  │      │".to_string(),
                            "├──────┤ NEW  │".to_string(),
                            "│ STG  │      │".to_string(),
                            "└──────┴──────┘".to_string(),
                        ],
                        assignment: SlotAssignment {
                            layout: SplitLayout::ThreeLeftTwoRightOne,
                            pin_slot: 2,
                            stage_slot: 1,
                        },
                    },
                ],
                0,
            ),
            _ => {
                let default_idx = if split.layout == SplitLayout::ThreeLeftTwoRightOne {
                    1
                } else {
                    2
                };
                (
                    vec![
                        PinSlotOption {
                            slot_id: SlotId::Slot1,
                            digit: 1,
                            title: "2×2 · Top-Left".to_string(),
                            description: "New top-left, #1 TR, #2 BL, Stage BR".to_string(),
                            ascii_preview: vec![
                                "┌──────┬──────┐".to_string(),
                                "│ NEW  │  #1  │".to_string(),
                                "├──────┼──────┤".to_string(),
                                "│  #2  │ STG  │".to_string(),
                                "└──────┴──────┘".to_string(),
                            ],
                            assignment: SlotAssignment {
                                layout: SplitLayout::FourGrid,
                                pin_slot: 0,
                                stage_slot: 3,
                            },
                        },
                        PinSlotOption {
                            slot_id: SlotId::Slot2,
                            digit: 2,
                            title: "2×2 · Top-Right".to_string(),
                            description: "#1 TL, new top-right, #2 BL, Stage BR".to_string(),
                            ascii_preview: vec![
                                "┌──────┬──────┐".to_string(),
                                "│  #1  │ NEW  │".to_string(),
                                "├──────┼──────┤".to_string(),
                                "│  #2  │ STG  │".to_string(),
                                "└──────┴──────┘".to_string(),
                            ],
                            assignment: SlotAssignment {
                                layout: SplitLayout::FourGrid,
                                pin_slot: 1,
                                stage_slot: 3,
                            },
                        },
                        PinSlotOption {
                            slot_id: SlotId::Slot3,
                            digit: 3,
                            title: "2×2 · Bottom-Left".to_string(),
                            description: "#1 TL, #2 TR, new bottom-left, Stage BR".to_string(),
                            ascii_preview: vec![
                                "┌──────┬──────┐".to_string(),
                                "│  #1  │  #2  │".to_string(),
                                "├──────┼──────┤".to_string(),
                                "│ NEW  │ STG  │".to_string(),
                                "└──────┴──────┘".to_string(),
                            ],
                            assignment: SlotAssignment {
                                layout: SplitLayout::FourGrid,
                                pin_slot: 2,
                                stage_slot: 3,
                            },
                        },
                        PinSlotOption {
                            slot_id: SlotId::Slot4,
                            digit: 4,
                            title: "2×2 · Bottom-Right".to_string(),
                            description: "#1 TL, #2 TR, Stage BL, new bottom-right".to_string(),
                            ascii_preview: vec![
                                "┌──────┬──────┐".to_string(),
                                "│  #1  │  #2  │".to_string(),
                                "├──────┼──────┤".to_string(),
                                "│ STG  │ NEW  │".to_string(),
                                "└──────┴──────┘".to_string(),
                            ],
                            assignment: SlotAssignment {
                                layout: SplitLayout::FourGrid,
                                pin_slot: 3,
                                stage_slot: 2,
                            },
                        },
                    ],
                    default_idx,
                )
            }
        };

        Self {
            target_thread_id: target_thread_id.into(),
            target_title: target_title.into(),
            current_pinned_count,
            options,
            selected_index: default_idx,
        }
    }

    pub fn selected_option(&self) -> Option<&PinSlotOption> {
        self.options.get(self.selected_index)
    }

    pub fn option_for_digit(&self, digit: u8) -> Option<&PinSlotOption> {
        self.options.iter().find(|opt| opt.digit == digit)
    }

    pub fn move_left(&mut self) {
        if self.selected_index % 2 == 1 {
            self.selected_index -= 1;
        }
    }

    pub fn move_right(&mut self) {
        if self.selected_index.is_multiple_of(2) && self.selected_index + 1 < self.options.len() {
            self.selected_index += 1;
        }
    }

    pub fn move_up(&mut self) {
        if self.options.len() <= 2 {
            self.selected_index = self.selected_index.saturating_sub(1);
        } else if self.selected_index >= 2 {
            self.selected_index -= 2;
        }
    }

    pub fn move_down(&mut self) {
        if self.options.is_empty() {
            return;
        }
        if self.options.len() <= 2 {
            self.selected_index = (self.selected_index + 1).min(self.options.len() - 1);
        } else if self.selected_index + 2 < self.options.len() {
            self.selected_index += 2;
        }
    }

    pub fn cycle_next(&mut self) {
        if !self.options.is_empty() {
            self.selected_index = (self.selected_index + 1) % self.options.len();
        }
    }

    pub fn cycle_prev(&mut self) {
        if !self.options.is_empty() {
            self.selected_index = (self.selected_index + self.options.len() - 1) % self.options.len();
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SplitPaneKind {
    Agent,
    Terminal,
    Group,
    WorktreeDiff,
    EmptyStage,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SplitPaneHit {
    pub slot_id: SlotId,
    pub outer_rect: Rect,
    pub content_inner: Option<Rect>,
    pub composer_inner: Option<Rect>,
    pub thread_id: Option<ThreadId>,
    pub kind: SplitPaneKind,
    pub is_pinned: bool,
    pub is_focused: bool,
    pub is_preview: bool,
    pub scroll_y: usize,
    pub rendered_lines: Arc<Vec<Line<'static>>>,
    pub rendered_meta: Arc<Vec<LineMeta>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SplitState {
    pub pinned: Vec<ThreadId>,
    pub active_stage: Option<ThreadId>,
    pub layout: SplitLayout,
    pub stage_slot: usize,
    pub focused_pane: SlotId,
    pub last_focused_pane: Option<SlotId>,
    pub rendered_panes: Vec<SplitPaneHit>,
    pub selection_slot: Option<SlotId>,
}

impl Default for SplitState {
    fn default() -> Self {
        Self {
            pinned: Vec::new(),
            active_stage: None,
            layout: SplitLayout::Single,
            stage_slot: 0,
            focused_pane: SlotId::Slot1,
            last_focused_pane: None,
            rendered_panes: Vec::new(),
            selection_slot: None,
        }
    }
}

impl SplitState {
    pub fn with_active_stage(thread_id: impl Into<String>) -> Self {
        let tid = thread_id.into();
        Self {
            active_stage: (!tid.is_empty()).then_some(tid),
            ..Self::default()
        }
    }

    pub fn is_split(&self) -> bool {
        !self.pinned.is_empty()
    }

    pub fn pane_count(&self) -> usize {
        self.pinned.len() + 1
    }

    pub fn is_pinned(&self, thread_id: &str) -> bool {
        self.pinned.iter().any(|id| id == thread_id)
    }

    pub fn pin_index(&self, thread_id: &str) -> Option<usize> {
        self.pinned.iter().position(|id| id == thread_id)
    }

    pub fn stage_slot_id(&self) -> SlotId {
        SlotId::from_index(self.stage_slot.min(self.pane_count().saturating_sub(1)))
            .unwrap_or(SlotId::Slot1)
    }

    pub fn is_stage_focused(&self) -> bool {
        self.focused_pane == self.stage_slot_id()
    }

    pub fn pinned_slot_for_thread(&self, thread_id: &str) -> Option<SlotId> {
        let mut pin_cursor = 0usize;
        for slot_idx in 0..self.pane_count() {
            if slot_idx == self.stage_slot {
                continue;
            }
            if self.pinned.get(pin_cursor).is_some_and(|id| id == thread_id) {
                return SlotId::from_index(slot_idx);
            }
            pin_cursor += 1;
        }
        None
    }

    pub fn slot_for_thread(&self, thread_id: &str) -> Option<SlotId> {
        if let Some(slot) = self.pinned_slot_for_thread(thread_id) {
            return Some(slot);
        }
        if self.active_stage.as_deref() == Some(thread_id) {
            return Some(self.stage_slot_id());
        }
        None
    }

    pub fn slot_target(&self, slot_index: usize) -> Option<SlotTarget> {
        let total = self.pane_count();
        if slot_index >= total {
            return None;
        }
        if slot_index == self.stage_slot {
            return Some(SlotTarget::Stage);
        }
        let mut pin_cursor = 0usize;
        for idx in 0..total {
            if idx == self.stage_slot {
                continue;
            }
            if idx == slot_index {
                return self.pinned.get(pin_cursor).cloned().map(SlotTarget::Pinned);
            }
            pin_cursor += 1;
        }
        None
    }

    pub fn thread_at_slot(&self, slot_index: usize) -> Option<&str> {
        let total = self.pane_count();
        if slot_index >= total {
            return None;
        }
        if slot_index == self.stage_slot {
            return self.active_stage.as_deref();
        }
        let mut pin_cursor = 0usize;
        for idx in 0..total {
            if idx == self.stage_slot {
                continue;
            }
            if idx == slot_index {
                return self.pinned.get(pin_cursor).map(String::as_str);
            }
            pin_cursor += 1;
        }
        None
    }

    pub fn focused_thread_id(&self) -> Option<&str> {
        self.thread_at_slot(self.focused_pane.index())
    }

    pub fn pin_with_assignment(
        &mut self,
        thread_id: impl Into<String>,
        assignment: SlotAssignment,
    ) -> Result<(), &'static str> {
        let tid = thread_id.into();
        if tid.is_empty() {
            return Err("Empty thread id");
        }
        if self.is_pinned(&tid) {
            return Err("Thread is already pinned");
        }
        if self.pinned.len() >= MAX_PINNED_PANES {
            return Err("Maximum 3 pinned panes reached");
        }
        let expected_total = self.pinned.len() + 2;
        if assignment.layout.pane_count() != expected_total {
            return Err("Slot assignment layout does not match pin count");
        }
        if assignment.pin_slot >= expected_total
            || assignment.stage_slot >= expected_total
            || assignment.pin_slot == assignment.stage_slot
        {
            return Err("Invalid slot assignment indices");
        }

        if self.active_stage.as_deref() == Some(tid.as_str()) {
            self.active_stage = None;
        }

        let existing = std::mem::take(&mut self.pinned);
        let mut existing_iter = existing.into_iter();
        let mut ordered_pins = Vec::with_capacity(expected_total - 1);
        for slot_idx in 0..expected_total {
            if slot_idx == assignment.stage_slot {
                continue;
            }
            if slot_idx == assignment.pin_slot {
                ordered_pins.push(tid.clone());
            } else if let Some(prev) = existing_iter.next() {
                ordered_pins.push(prev);
            }
        }
        ordered_pins.extend(existing_iter);

        self.pinned = ordered_pins;
        self.layout = assignment.layout;
        self.stage_slot = assignment.stage_slot;
        self.focused_pane = SlotId::from_index(assignment.pin_slot).unwrap_or(SlotId::Slot1);
        self.last_focused_pane = None;
        self.rendered_panes.clear();
        self.selection_slot = None;
        Ok(())
    }

    pub fn pin_next_available(&mut self, thread_id: impl Into<String>) -> Result<(), &'static str> {
        let tid = thread_id.into();
        let modal = PinSlotPickerModal::for_split(self, tid.clone(), tid.clone());
        let assignment = modal
            .selected_option()
            .map(|opt| opt.assignment)
            .ok_or("No available split slot")?;
        self.pin_with_assignment(tid, assignment)
    }

    pub fn unpin(&mut self, thread_id: &str) -> bool {
        self.unpin_internal(thread_id, true)
    }

    fn unpin_internal(&mut self, thread_id: &str, restore_stage_when_empty: bool) -> bool {
        let Some(pos) = self.pin_index(thread_id) else {
            return false;
        };
        let prev_focused_thread = self.focused_thread_id().map(str::to_string);
        self.pinned.remove(pos);

        match self.pinned.len() {
            0 => {
                self.layout = SplitLayout::Single;
                self.stage_slot = 0;
                if restore_stage_when_empty && self.active_stage.is_none() {
                    self.active_stage = Some(thread_id.to_string());
                }
                self.focused_pane = SlotId::Slot1;
            }
            1 => {
                self.layout = SplitLayout::TwoEqual;
                self.stage_slot = usize::from(self.stage_slot != 0);
                self.reconcile_focus_after_collapse(prev_focused_thread.as_deref(), thread_id);
            }
            2 => {
                if self.layout == SplitLayout::FourGrid || self.layout.pane_count() != 3 {
                    self.layout = SplitLayout::ThreeLeftOneRightTwo;
                }
                self.stage_slot = self.stage_slot.min(2);
                self.reconcile_focus_after_collapse(prev_focused_thread.as_deref(), thread_id);
            }
            _ => {
                self.layout = SplitLayout::FourGrid;
                self.stage_slot = self.stage_slot.min(3);
                self.reconcile_focus_after_collapse(prev_focused_thread.as_deref(), thread_id);
            }
        }
        self.rendered_panes.clear();
        self.selection_slot = None;
        self.last_focused_pane = None;
        true
    }

    fn reconcile_focus_after_collapse(
        &mut self,
        prev_focused_thread: Option<&str>,
        removed_thread: &str,
    ) {
        if let Some(prev) = prev_focused_thread.filter(|id| *id != removed_thread) {
            if let Some(slot) = self.slot_for_thread(prev) {
                self.focused_pane = slot;
                return;
            }
        }
        self.focused_pane = self.stage_slot_id();
    }

    pub fn unpin_all(&mut self, fallback_active_thread: Option<&str>) -> usize {
        let count = self.pinned.len();
        if count == 0 {
            return 0;
        }
        if self.active_stage.is_none() {
            self.active_stage = fallback_active_thread
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .or_else(|| self.pinned.first().cloned());
        }
        self.pinned.clear();
        self.layout = SplitLayout::Single;
        self.stage_slot = 0;
        self.focused_pane = SlotId::Slot1;
        self.last_focused_pane = None;
        self.rendered_panes.clear();
        self.selection_slot = None;
        count
    }

    pub fn remove_thread(&mut self, thread_id: &str) {
        if self.active_stage.as_deref() == Some(thread_id) {
            self.active_stage = None;
        }
        if !self.unpin_internal(thread_id, false) {
            self.last_focused_pane = self
                .last_focused_pane
                .filter(|s| s.index() < self.pane_count() && *s != self.focused_pane);
        }
    }

    fn set_focused_pane(&mut self, slot: SlotId) {
        if slot.index() < self.pane_count() && slot != self.focused_pane {
            self.last_focused_pane = Some(self.focused_pane);
            self.focused_pane = slot;
        }
    }

    pub fn sync_active_selection(&mut self, thread_id: impl Into<String>) {
        let tid = thread_id.into();
        if tid.is_empty() {
            return;
        }
        if let Some(slot) = self.pinned_slot_for_thread(&tid) {
            self.set_focused_pane(slot);
        } else {
            self.active_stage = Some(tid);
            self.set_focused_pane(self.stage_slot_id());
        }
    }

    pub fn focus_next_pane(&mut self) -> Option<ThreadId> {
        let next_idx = (self.focused_pane.index() + 1) % self.pane_count();
        self.set_focused_pane(SlotId::from_index(next_idx).unwrap_or(SlotId::Slot1));
        self.focused_thread_id().map(str::to_string)
    }

    pub fn focus_prev_pane(&mut self) -> Option<ThreadId> {
        let total = self.pane_count();
        let prev_idx = (self.focused_pane.index() + total - 1) % total;
        self.set_focused_pane(SlotId::from_index(prev_idx).unwrap_or(SlotId::Slot1));
        self.focused_thread_id().map(str::to_string)
    }

    pub fn focus_slot(&mut self, slot: SlotId) -> bool {
        if slot.index() < self.pane_count() {
            self.set_focused_pane(slot);
            true
        } else {
            false
        }
    }

    pub fn neighbor_slot(&self, dir: SplitDirection) -> Option<SlotId> {
        use SlotId::{Slot1, Slot2, Slot3, Slot4};
        use SplitDirection::{Down, Left, Right, Up};
        use SplitLayout::{FourGrid, Single, ThreeLeftOneRightTwo, ThreeLeftTwoRightOne, TwoEqual};
        match (self.layout, self.focused_pane, dir) {
            (Single, _, _) => None,
            (TwoEqual, Slot1, Right) => Some(Slot2),
            (TwoEqual, Slot2, Left) => Some(Slot1),
            (ThreeLeftOneRightTwo, Slot1, Right) => {
                Some(if self.last_focused_pane == Some(Slot3) { Slot3 } else { Slot2 })
            }
            (ThreeLeftOneRightTwo, Slot2 | Slot3, Left) => Some(Slot1),
            (ThreeLeftOneRightTwo, Slot2, Down) => Some(Slot3),
            (ThreeLeftOneRightTwo, Slot3, Up) => Some(Slot2),
            (ThreeLeftTwoRightOne, Slot3, Left) => {
                Some(if self.last_focused_pane == Some(Slot2) { Slot2 } else { Slot1 })
            }
            (ThreeLeftTwoRightOne, Slot1 | Slot2, Right) => Some(Slot3),
            (ThreeLeftTwoRightOne, Slot1, Down) => Some(Slot2),
            (ThreeLeftTwoRightOne, Slot2, Up) => Some(Slot1),
            (FourGrid, Slot1, Right) | (FourGrid, Slot4, Up) => Some(Slot2),
            (FourGrid, Slot2, Left) | (FourGrid, Slot3, Up) => Some(Slot1),
            (FourGrid, Slot1, Down) | (FourGrid, Slot4, Left) => Some(Slot3),
            (FourGrid, Slot2, Down) | (FourGrid, Slot3, Right) => Some(Slot4),
            _ => None,
        }
    }

    pub fn focus_direction(&mut self, dir: SplitDirection) -> Option<SlotId> {
        let target = self.neighbor_slot(dir)?;
        self.set_focused_pane(target);
        Some(target)
    }

    pub fn hit_test(&self, pos: Position) -> Option<&SplitPaneHit> {
        self.rendered_panes
            .iter()
            .find(|hit| hit.outer_rect.contains(pos))
    }

    pub fn hit_for_slot(&self, slot: SlotId) -> Option<&SplitPaneHit> {
        self.rendered_panes
            .iter()
            .find(|hit| hit.slot_id == slot)
    }

    pub fn compute_split_rects(&self, area: Rect) -> Vec<SplitPaneSlot> {
        let rects = split_rects_for_layout(self.layout, area);
        let total = rects.len();
        let stage_idx = self.stage_slot.min(total.saturating_sub(1));
        let mut pin_cursor = 0usize;
        let mut out = Vec::with_capacity(total);

        for (idx, rect) in rects.into_iter().enumerate() {
            let slot_id = SlotId::from_index(idx).unwrap_or(SlotId::Slot1);
            let is_focused = self.focused_pane == slot_id;
            if idx == stage_idx {
                out.push(SplitPaneSlot {
                    slot_id,
                    slot_index: idx,
                    label: "Stage".to_string(),
                    rect,
                    thread_id: self.active_stage.clone(),
                    is_pinned: false,
                    is_focused,
                });
            } else {
                let thread_id = self.pinned.get(pin_cursor).cloned();
                let pin_num = pin_cursor + 1;
                pin_cursor += 1;
                out.push(SplitPaneSlot {
                    slot_id,
                    slot_index: idx,
                    label: format!("📌 #{pin_num}"),
                    rect,
                    thread_id,
                    is_pinned: true,
                    is_focused,
                });
            }
        }
        out
    }
}

fn split_rects_for_layout(layout: SplitLayout, area: Rect) -> Vec<Rect> {
    match layout {
        SplitLayout::Single => vec![area],
        SplitLayout::TwoEqual => {
            let cols = Layout::default()
                .direction(Direction::Horizontal)
                .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
                .split(area);
            vec![cols[0], cols[1]]
        }
        SplitLayout::ThreeLeftOneRightTwo => {
            let cols = Layout::default()
                .direction(Direction::Horizontal)
                .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
                .split(area);
            let right = Layout::default()
                .direction(Direction::Vertical)
                .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
                .split(cols[1]);
            vec![cols[0], right[0], right[1]]
        }
        SplitLayout::ThreeLeftTwoRightOne => {
            let cols = Layout::default()
                .direction(Direction::Horizontal)
                .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
                .split(area);
            let left = Layout::default()
                .direction(Direction::Vertical)
                .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
                .split(cols[0]);
            vec![left[0], left[1], cols[1]]
        }
        SplitLayout::FourGrid => {
            let rows = Layout::default()
                .direction(Direction::Vertical)
                .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
                .split(area);
            let top = Layout::default()
                .direction(Direction::Horizontal)
                .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
                .split(rows[0]);
            let bot = Layout::default()
                .direction(Direction::Horizontal)
                .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
                .split(rows[1]);
            vec![top[0], top[1], bot[0], bot[1]]
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_geometry_covers_all_five_split_modes() {
        let area = Rect::new(0, 0, 100, 40);

        let mut st = SplitState::with_active_stage("s0");
        let single = st.compute_split_rects(area);
        assert_eq!(single.len(), 1);
        assert_eq!(single[0].rect, area);
        assert!(!single[0].is_pinned);
        assert!(single[0].is_focused);
        assert_eq!(single[0].thread_id.as_deref(), Some("s0"));

        st.pin_next_available("p1").unwrap();
        assert_eq!(st.layout, SplitLayout::TwoEqual);
        let two = st.compute_split_rects(area);
        assert_eq!(two.len(), 2);
        assert_eq!(two[0].rect.width + two[1].rect.width, 100);
        assert_eq!(two[0].rect.height, 40);
        assert_eq!(two[1].rect.height, 40);
        assert!(two[0].is_pinned);
        assert!(!two[1].is_pinned);

        st.pin_next_available("p2").unwrap();
        assert_eq!(st.layout, SplitLayout::ThreeLeftOneRightTwo);
        let three = st.compute_split_rects(area);
        assert_eq!(three.len(), 3);
        assert_eq!(three[0].rect.height, 40);
        assert_eq!(three[1].rect.height + three[2].rect.height, 40);

        st.pin_next_available("p3").unwrap();
        assert_eq!(st.layout, SplitLayout::FourGrid);
        let four = st.compute_split_rects(area);
        assert_eq!(four.len(), 4);
        assert_eq!(four[0].rect.width + four[1].rect.width, 100);
        assert_eq!(four[2].rect.width + four[3].rect.width, 100);
        assert_eq!(four[0].rect.height + four[2].rect.height, 40);
        assert_eq!(four[1].rect.height + four[3].rect.height, 40);
    }

    #[test]
    fn sync_active_selection_never_duplicates_pinned_into_stage() {
        let mut st = SplitState::with_active_stage("s0");
        st.pin_next_available("p1").unwrap();
        st.sync_active_selection("s1");
        assert_eq!(st.active_stage.as_deref(), Some("s1"));
        assert_eq!(st.focused_pane, st.stage_slot_id());

        st.sync_active_selection("p1");
        assert_eq!(st.active_stage.as_deref(), Some("s1"));
        assert_eq!(st.focused_pane, SlotId::Slot1);
    }

    #[test]
    fn unpin_collapse_preserves_stage_from_four_down_to_single() {
        let mut st = SplitState::with_active_stage("stage");
        st.pin_next_available("p1").unwrap();
        st.pin_next_available("p2").unwrap();
        st.pin_next_available("p3").unwrap();
        assert_eq!(st.pane_count(), 4);

        assert!(st.unpin("p2"));
        assert_eq!(st.pane_count(), 3);
        assert_eq!(st.active_stage.as_deref(), Some("stage"));

        assert!(st.unpin("p1"));
        assert_eq!(st.pane_count(), 2);
        assert_eq!(st.layout, SplitLayout::TwoEqual);
        assert_eq!(st.active_stage.as_deref(), Some("stage"));

        assert!(st.unpin("p3"));
        assert_eq!(st.pane_count(), 1);
        assert_eq!(st.layout, SplitLayout::Single);
        assert!(!st.is_split());
        assert_eq!(st.active_stage.as_deref(), Some("stage"));
    }

    #[test]
    fn remove_thread_cleans_up_pinned_and_stage_without_reintroducing_deleted() {
        let mut st = SplitState::with_active_stage("s0");
        st.pin_next_available("p1").unwrap();
        st.remove_thread("s0");
        assert_eq!(st.active_stage, None);
        assert_eq!(st.pinned, vec!["p1".to_string()]);

        st.remove_thread("p1");
        assert!(st.pinned.is_empty());
        assert_eq!(st.active_stage, None);
        assert_eq!(st.layout, SplitLayout::Single);
    }
}
