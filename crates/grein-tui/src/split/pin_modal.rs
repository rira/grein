use super::{SlotAssignment, SlotId, SplitLayout, SplitState, ThreadId, MAX_PINNED_PANES};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PinSlotOption {
    pub slot_id: SlotId,
    pub digit: u8,
    pub title: String,
    pub description: String,
    pub ascii_preview: Vec<String>,
    pub assignment: SlotAssignment,
    pub existing_pin_order: Vec<usize>,
}

impl PinSlotOption {
    pub fn pin_badge(&self) -> String {
        format!("📌 #{}", self.digit)
    }

    pub fn concise_title(&self) -> &str {
        match self.title.as_str() {
            "Left (Pin | Stage)" => "Left",
            "Right (Stage | Pin)" => "Right",
            "1+2 · Top-Right" => "1+2 Top-R",
            "1+2 · Bottom-Right" => "1+2 Bot-R",
            "2+1 · Top-Left" => "2+1 Top-L",
            "2+1 · Bottom-Left" => "2+1 Bot-L",
            "2×2 · Top-Left" => "2×2 TL",
            "2×2 · Top-Right" => "2×2 TR",
            "2×2 · Bottom-Left" => "2×2 BL",
            "2×2 · Bottom-Right" => "2×2 BR",
            other => other,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GridCell {
    New,
    Stage,
    ExistingPin(usize),
}

fn cell_desc(cell: GridCell) -> &'static str {
    match cell {
        GridCell::New => "new",
        GridCell::Stage => "Stage",
        GridCell::ExistingPin(0) => "#1",
        GridCell::ExistingPin(_) => "#2",
    }
}

fn cell_box(cell: GridCell) -> &'static str {
    match cell {
        GridCell::New => " NEW  ",
        GridCell::Stage => " STG  ",
        GridCell::ExistingPin(0) => "  #1  ",
        GridCell::ExistingPin(_) => "  #2  ",
    }
}

fn build_pin_option(
    digit: u8,
    title: &str,
    layout: SplitLayout,
    cells: &[GridCell],
) -> PinSlotOption {
    let slot_id = SlotId::from_index((digit - 1) as usize).unwrap_or(SlotId::Slot1);
    let pin_slot = cells.iter().position(|c| *c == GridCell::New).unwrap_or(0);
    let stage_slot = cells
        .iter()
        .position(|c| *c == GridCell::Stage)
        .unwrap_or(0);
    let existing_pin_order = cells
        .iter()
        .filter_map(|c| match c {
            GridCell::ExistingPin(idx) => Some(*idx),
            _ => None,
        })
        .collect();
    let (description, ascii_preview) = match layout {
        SplitLayout::TwoEqual => (
            if pin_slot == 0 {
                "Pin on left 50%, Active Stage on right 50%".to_string()
            } else {
                "Active Stage on left 50%, pin on right 50%".to_string()
            },
            vec![
                "┌──────┬──────┐".to_string(),
                format!("│{}│{}│", cell_box(cells[0]), cell_box(cells[1])),
                "└──────┴──────┘".to_string(),
            ],
        ),
        SplitLayout::ThreeLeftOneRightTwo => (
            format!(
                "{} left, {} top-right, {} bottom-right",
                cell_desc(cells[0]),
                cell_desc(cells[1]),
                cell_desc(cells[2])
            ),
            vec![
                "┌──────┬──────┐".to_string(),
                format!("│{}│{}│", cell_box(cells[0]), cell_box(cells[1])),
                "│      ├──────┤".to_string(),
                format!("│      │{}│", cell_box(cells[2])),
                "└──────┴──────┘".to_string(),
            ],
        ),
        SplitLayout::ThreeLeftTwoRightOne => (
            format!(
                "{} top-left, {} bottom-left, {} right",
                cell_desc(cells[0]),
                cell_desc(cells[1]),
                cell_desc(cells[2])
            ),
            vec![
                "┌──────┬──────┐".to_string(),
                format!("│{}│      │", cell_box(cells[0])),
                format!("├──────┤{}│", cell_box(cells[2])),
                format!("│{}│      │", cell_box(cells[1])),
                "└──────┴──────┘".to_string(),
            ],
        ),
        _ => {
            let tl = if cells[0] == GridCell::New {
                "New"
            } else {
                cell_desc(cells[0])
            };
            (
                format!(
                    "{tl} TL, {} TR, {} BL, {} BR",
                    cell_desc(cells[1]),
                    cell_desc(cells[2]),
                    cell_desc(cells[3])
                ),
                vec![
                    "┌──────┬──────┐".to_string(),
                    format!("│{}│{}│", cell_box(cells[0]), cell_box(cells[1])),
                    "├──────┼──────┤".to_string(),
                    format!("│{}│{}│", cell_box(cells[2]), cell_box(cells[3])),
                    "└──────┴──────┘".to_string(),
                ],
            )
        }
    };
    PinSlotOption {
        slot_id,
        digit,
        title: title.to_string(),
        description,
        ascii_preview,
        assignment: SlotAssignment {
            layout,
            pin_slot,
            stage_slot,
        },
        existing_pin_order,
    }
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
        use GridCell::{ExistingPin, New, Stage};
        const P1: GridCell = ExistingPin(0);
        const P2: GridCell = ExistingPin(1);

        let current_pinned_count = split.pinned.len().min(MAX_PINNED_PANES - 1);
        let (options, default_idx) = match current_pinned_count {
            0 => (
                vec![
                    build_pin_option(
                        1,
                        "Left (Pin | Stage)",
                        SplitLayout::TwoEqual,
                        &[New, Stage],
                    ),
                    build_pin_option(
                        2,
                        "Right (Stage | Pin)",
                        SplitLayout::TwoEqual,
                        &[Stage, New],
                    ),
                ],
                0,
            ),
            1 => {
                let (c1, c2, c3, c4) = if split.stage_slot == 0 {
                    (
                        [Stage, New, P1],
                        [Stage, P1, New],
                        [New, Stage, P1],
                        [Stage, New, P1],
                    )
                } else {
                    (
                        [P1, New, Stage],
                        [P1, Stage, New],
                        [New, P1, Stage],
                        [P1, New, Stage],
                    )
                };
                (
                    vec![
                        build_pin_option(
                            1,
                            "1+2 · Top-Right",
                            SplitLayout::ThreeLeftOneRightTwo,
                            &c1,
                        ),
                        build_pin_option(
                            2,
                            "1+2 · Bottom-Right",
                            SplitLayout::ThreeLeftOneRightTwo,
                            &c2,
                        ),
                        build_pin_option(
                            3,
                            "2+1 · Top-Left",
                            SplitLayout::ThreeLeftTwoRightOne,
                            &c3,
                        ),
                        build_pin_option(
                            4,
                            "2+1 · Bottom-Left",
                            SplitLayout::ThreeLeftTwoRightOne,
                            &c4,
                        ),
                    ],
                    0,
                )
            }
            _ => {
                let default_idx = if split.layout == SplitLayout::ThreeLeftTwoRightOne {
                    1
                } else {
                    2
                };
                let (tl, tr, bl, br) = match (split.layout, split.stage_slot.min(2)) {
                    (SplitLayout::ThreeLeftTwoRightOne, 0) => (
                        [New, Stage, P1, P2],
                        [Stage, New, P1, P2],
                        [Stage, P2, New, P1],
                        [Stage, P2, P1, New],
                    ),
                    (SplitLayout::ThreeLeftTwoRightOne, 1) => (
                        [New, P1, Stage, P2],
                        [P1, New, Stage, P2],
                        [P1, P2, New, Stage],
                        [P1, P2, Stage, New],
                    ),
                    (SplitLayout::ThreeLeftTwoRightOne, _) => (
                        [New, P1, P2, Stage],
                        [P1, New, P2, Stage],
                        [P1, Stage, New, P2],
                        [P1, Stage, P2, New],
                    ),
                    (_, 0) => (
                        [New, P1, Stage, P2],
                        [Stage, New, P1, P2],
                        [Stage, P1, New, P2],
                        [Stage, P1, P2, New],
                    ),
                    (_, 1) => (
                        [New, Stage, P1, P2],
                        [P1, New, P2, Stage],
                        [P1, Stage, New, P2],
                        [P1, Stage, P2, New],
                    ),
                    (_, _) => (
                        [New, P2, P1, Stage],
                        [P1, New, P2, Stage],
                        [P1, P2, New, Stage],
                        [P1, P2, Stage, New],
                    ),
                };
                (
                    vec![
                        build_pin_option(1, "2×2 · Top-Left", SplitLayout::FourGrid, &tl),
                        build_pin_option(2, "2×2 · Top-Right", SplitLayout::FourGrid, &tr),
                        build_pin_option(3, "2×2 · Bottom-Left", SplitLayout::FourGrid, &bl),
                        build_pin_option(4, "2×2 · Bottom-Right", SplitLayout::FourGrid, &br),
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
            self.selected_index =
                (self.selected_index + self.options.len() - 1) % self.options.len();
        }
    }
}
