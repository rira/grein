use std::str::FromStr;

use crossterm::event::{KeyCode, KeyModifiers};
use serde::{Deserialize, Serialize};

use super::KeyChord;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum BindableAction {
    EnterManageMode,
    ToggleZoom,
    ScrollUp,
    ScrollDown,
    PrevSibling,
    NextSibling,
    TreeUp,
    TreeDown,
    TreeParent,
    TreeChild,
    ToggleWorktrees,
    JumpTerminal,
    NewAgent,
    NewTerminal,
    NewRootTerminal,
    ForkThread,
    Worktree,
    CommandPalette,
    QuickSwitch,
    Help,
    ToggleCards,
    ToggleTrace,
    ToggleTower,
    CopyReply,
    Steer,
    Quit,
    FocusNextPane,
    FocusPrevPane,
    FocusPaneLeft,
    FocusPaneRight,
    FocusPaneUp,
    FocusPaneDown,
    ResizePaneLeft,
    ResizePaneRight,
    ResizePaneUp,
    ResizePaneDown,
    ResetPaneSizes,
    AcceptCompletion,
    NextCompletion,
    PrevCompletion,
    DismissCompletion,
}

impl BindableAction {
    pub fn all() -> &'static [BindableAction] {
        &[
            Self::EnterManageMode,
            Self::ToggleZoom,
            Self::ScrollUp,
            Self::ScrollDown,
            Self::PrevSibling,
            Self::NextSibling,
            Self::TreeUp,
            Self::TreeDown,
            Self::TreeParent,
            Self::TreeChild,
            Self::ToggleWorktrees,
            Self::JumpTerminal,
            Self::NewAgent,
            Self::NewTerminal,
            Self::NewRootTerminal,
            Self::ForkThread,
            Self::Worktree,
            Self::CommandPalette,
            Self::QuickSwitch,
            Self::Help,
            Self::ToggleCards,
            Self::ToggleTrace,
            Self::ToggleTower,
            Self::CopyReply,
            Self::Steer,
            Self::Quit,
            Self::FocusNextPane,
            Self::FocusPrevPane,
            Self::FocusPaneLeft,
            Self::FocusPaneRight,
            Self::FocusPaneUp,
            Self::FocusPaneDown,
            Self::ResizePaneLeft,
            Self::ResizePaneRight,
            Self::ResizePaneUp,
            Self::ResizePaneDown,
            Self::ResetPaneSizes,
            Self::AcceptCompletion,
            Self::NextCompletion,
            Self::PrevCompletion,
            Self::DismissCompletion,
        ]
    }

    pub fn is_composer_completion(self) -> bool {
        matches!(
            self,
            Self::AcceptCompletion
                | Self::NextCompletion
                | Self::PrevCompletion
                | Self::DismissCompletion
        )
    }

    pub fn is_write_action(self) -> bool {
        !self.is_composer_completion()
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::EnterManageMode => "enter_manage_mode",
            Self::ToggleZoom => "toggle_zoom",
            Self::ScrollUp => "scroll_up",
            Self::ScrollDown => "scroll_down",
            Self::PrevSibling => "prev_sibling",
            Self::NextSibling => "next_sibling",
            Self::TreeUp => "tree_up",
            Self::TreeDown => "tree_down",
            Self::TreeParent => "tree_parent",
            Self::TreeChild => "tree_child",
            Self::ToggleWorktrees => "toggle_worktrees",
            Self::JumpTerminal => "jump_terminal",
            Self::NewAgent => "new_agent",
            Self::NewTerminal => "new_terminal",
            Self::NewRootTerminal => "new_root_terminal",
            Self::ForkThread => "fork_thread",
            Self::Worktree => "worktree",
            Self::CommandPalette => "command_palette",
            Self::QuickSwitch => "quick_switch",
            Self::Help => "help",
            Self::ToggleCards => "toggle_cards",
            Self::ToggleTrace => "toggle_trace",
            Self::ToggleTower => "toggle_tower",
            Self::CopyReply => "copy_reply",
            Self::Steer => "steer",
            Self::Quit => "quit",
            Self::FocusNextPane => "focus_next_pane",
            Self::FocusPrevPane => "focus_prev_pane",
            Self::FocusPaneLeft => "focus_pane_left",
            Self::FocusPaneRight => "focus_pane_right",
            Self::FocusPaneUp => "focus_pane_up",
            Self::FocusPaneDown => "focus_pane_down",
            Self::ResizePaneLeft => "resize_pane_left",
            Self::ResizePaneRight => "resize_pane_right",
            Self::ResizePaneUp => "resize_pane_up",
            Self::ResizePaneDown => "resize_pane_down",
            Self::ResetPaneSizes => "reset_pane_sizes",
            Self::AcceptCompletion => "accept_completion",
            Self::NextCompletion => "next_completion",
            Self::PrevCompletion => "prev_completion",
            Self::DismissCompletion => "dismiss_completion",
        }
    }

    pub fn description(&self) -> &'static str {
        match self {
            Self::EnterManageMode => "Toggle WRITE <-> MANAGE sidebar",
            Self::ToggleZoom => "Toggle sidebar zoom",
            Self::ScrollUp => "Scroll terminal/transcript up",
            Self::ScrollDown => "Scroll terminal/transcript down",
            Self::PrevSibling => "Switch to previous sibling thread",
            Self::NextSibling => "Switch to next sibling thread",
            Self::TreeUp => "Switch to previous sibling thread in tree",
            Self::TreeDown => "Switch to next sibling thread in tree",
            Self::TreeParent => "Switch to parent thread in tree",
            Self::TreeChild => "Switch to child thread in tree",
            Self::ToggleWorktrees => "Toggle Grein <-> Worktrees view",
            Self::JumpTerminal => "Open or jump to terminal",
            Self::NewAgent => "Create new root agent thread",
            Self::NewTerminal => "Create new child shell terminal",
            Self::NewRootTerminal => "Create new root shell terminal",
            Self::ForkThread => "Fork active thread",
            Self::Worktree => "Ensure thread worktree",
            Self::CommandPalette => "Open sidebar command palette",
            Self::QuickSwitch => "Open fuzzy thread/shell quick-switcher",
            Self::Help => "Open help modal",
            Self::ToggleCards => "Toggle tool/shell cards",
            Self::ToggleTrace => "Toggle execution trace waterfall",
            Self::ToggleTower => "Toggle fleet Control Tower dashboard",
            Self::CopyReply => "Copy last reply or terminal screen",
            Self::Steer => "Steer active turn immediately",
            Self::Quit => "Quit Grein",
            Self::FocusNextPane => "Cycle focus to next split pane",
            Self::FocusPrevPane => "Cycle focus to previous split pane",
            Self::FocusPaneLeft => "Focus split pane to the left",
            Self::FocusPaneRight => "Focus split pane to the right",
            Self::FocusPaneUp => "Focus split pane above",
            Self::FocusPaneDown => "Focus split pane below",
            Self::ResizePaneLeft => "Resize focused split pane left",
            Self::ResizePaneRight => "Resize focused split pane right",
            Self::ResizePaneUp => "Resize focused split pane up",
            Self::ResizePaneDown => "Resize focused split pane down",
            Self::ResetPaneSizes => "Reset split pane sizes to equal",
            Self::AcceptCompletion => "Accept inline Composer completion",
            Self::NextCompletion => "Next inline Composer completion",
            Self::PrevCompletion => "Previous inline Composer completion",
            Self::DismissCompletion => "Dismiss inline Composer completion",
        }
    }

    #[allow(clippy::should_implement_trait)]
    pub fn from_str(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "enter_manage_mode" | "manage" | "tree" | "toggle_tree" | "manage_mode" => {
                Some(Self::EnterManageMode)
            }
            "toggle_zoom" | "zoom" => Some(Self::ToggleZoom),
            "scroll_up" | "page_up" | "scrollback_up" => Some(Self::ScrollUp),
            "scroll_down" | "page_down" | "scrollback_down" => Some(Self::ScrollDown),
            "prev_sibling" | "previous_sibling" | "sibling_prev" => Some(Self::PrevSibling),
            "next_sibling" | "sibling_next" => Some(Self::NextSibling),
            "tree_up" | "tree_prev" | "sibling_up" => Some(Self::TreeUp),
            "tree_down" | "tree_next" | "sibling_down" => Some(Self::TreeDown),
            "tree_parent" | "tree_up_level" | "parent_thread" => Some(Self::TreeParent),
            "tree_child" | "tree_down_level" | "child_thread" => Some(Self::TreeChild),
            "toggle_worktrees" | "worktrees" | "wt_view" => Some(Self::ToggleWorktrees),
            "jump_terminal" | "terminal" | "term" => Some(Self::JumpTerminal),
            "new_agent" | "create_root" | "new_root" | "new" => Some(Self::NewAgent),
            "new_terminal" | "new_shell" | "child_terminal" | "child_shell" => {
                Some(Self::NewTerminal)
            }
            "new_root_terminal" | "new_root_shell" | "root_terminal" | "root_shell" => {
                Some(Self::NewRootTerminal)
            }
            "fork_thread" | "fork" | "branch" => Some(Self::ForkThread),
            "worktree" | "ensure_worktree" | "wt" => Some(Self::Worktree),
            "command_palette" | "palette" | "cmd" => Some(Self::CommandPalette),
            "quick_switch" | "switch" | "jump" => Some(Self::QuickSwitch),
            "help" | "show_help" => Some(Self::Help),
            "toggle_cards" | "cards" => Some(Self::ToggleCards),
            "toggle_trace" | "trace" | "waterfall" => Some(Self::ToggleTrace),
            "toggle_tower" | "tower" | "control_tower" | "dashboard" => Some(Self::ToggleTower),
            "copy_reply" | "copy" => Some(Self::CopyReply),
            "steer" | "steer_turn" => Some(Self::Steer),
            "quit" | "exit" => Some(Self::Quit),
            "focus_next_pane" | "next_pane" | "split_next" => Some(Self::FocusNextPane),
            "focus_prev_pane" | "focus_previous_pane" | "prev_pane" | "split_prev" => {
                Some(Self::FocusPrevPane)
            }
            "focus_pane_left" | "pane_left" | "split_left" => Some(Self::FocusPaneLeft),
            "focus_pane_right" | "pane_right" | "split_right" => Some(Self::FocusPaneRight),
            "focus_pane_up" | "pane_up" | "split_up" => Some(Self::FocusPaneUp),
            "focus_pane_down" | "pane_down" | "split_down" => Some(Self::FocusPaneDown),
            "resize_pane_left" | "resize_left" => Some(Self::ResizePaneLeft),
            "resize_pane_right" | "resize_right" => Some(Self::ResizePaneRight),
            "resize_pane_up" | "resize_up" => Some(Self::ResizePaneUp),
            "resize_pane_down" | "resize_down" => Some(Self::ResizePaneDown),
            "reset_pane_sizes" | "reset_panes" | "resize_reset" => Some(Self::ResetPaneSizes),
            "accept_completion" | "complete" | "completion_accept" => Some(Self::AcceptCompletion),
            "next_completion" | "completion_next" => Some(Self::NextCompletion),
            "prev_completion" | "previous_completion" | "completion_prev" => {
                Some(Self::PrevCompletion)
            }
            "dismiss_completion" | "completion_dismiss" => Some(Self::DismissCompletion),
            _ => None,
        }
    }

    pub fn default_chords(&self) -> Vec<KeyChord> {
        match self {
            Self::EnterManageMode => vec![KeyChord::new(KeyCode::Char('g'), KeyModifiers::CONTROL)],
            Self::Steer => vec![KeyChord::new(KeyCode::Enter, KeyModifiers::CONTROL)],
            Self::TreeUp => vec![KeyChord::new(KeyCode::Up, KeyModifiers::SHIFT)],
            Self::TreeDown => vec![KeyChord::new(KeyCode::Down, KeyModifiers::SHIFT)],
            Self::TreeParent => vec![KeyChord::new(KeyCode::Left, KeyModifiers::SHIFT)],
            Self::TreeChild => vec![KeyChord::new(KeyCode::Right, KeyModifiers::SHIFT)],
            Self::CommandPalette => vec![
                KeyChord::new(
                    KeyCode::Char('p'),
                    KeyModifiers::CONTROL | KeyModifiers::SHIFT,
                ),
                KeyChord::new(KeyCode::Char('p'), KeyModifiers::ALT),
            ],
            Self::QuickSwitch => vec![
                KeyChord::new(
                    KeyCode::Char('o'),
                    KeyModifiers::CONTROL | KeyModifiers::SHIFT,
                ),
                KeyChord::new(KeyCode::Char('o'), KeyModifiers::ALT),
            ],
            Self::ToggleCards => vec![KeyChord::new(KeyCode::Char('o'), KeyModifiers::CONTROL)],
            Self::ToggleTrace => vec![KeyChord::new(
                KeyCode::Char('t'),
                KeyModifiers::CONTROL | KeyModifiers::SHIFT,
            )],
            Self::ToggleTower => vec![KeyChord::new(
                KeyCode::Char('g'),
                KeyModifiers::CONTROL | KeyModifiers::SHIFT,
            )],
            Self::FocusPaneLeft => vec![KeyChord::new(
                KeyCode::Left,
                KeyModifiers::CONTROL | KeyModifiers::SHIFT,
            )],
            Self::FocusPaneRight => vec![KeyChord::new(
                KeyCode::Right,
                KeyModifiers::CONTROL | KeyModifiers::SHIFT,
            )],
            Self::FocusPaneUp => vec![KeyChord::new(
                KeyCode::Up,
                KeyModifiers::CONTROL | KeyModifiers::SHIFT,
            )],
            Self::FocusPaneDown => vec![KeyChord::new(
                KeyCode::Down,
                KeyModifiers::CONTROL | KeyModifiers::SHIFT,
            )],
            Self::ResizePaneLeft => vec![KeyChord::new(
                KeyCode::Left,
                KeyModifiers::ALT | KeyModifiers::SHIFT,
            )],
            Self::ResizePaneRight => vec![KeyChord::new(
                KeyCode::Right,
                KeyModifiers::ALT | KeyModifiers::SHIFT,
            )],
            Self::ResizePaneUp => vec![KeyChord::new(
                KeyCode::Up,
                KeyModifiers::ALT | KeyModifiers::SHIFT,
            )],
            Self::ResizePaneDown => vec![KeyChord::new(
                KeyCode::Down,
                KeyModifiers::ALT | KeyModifiers::SHIFT,
            )],
            Self::ResetPaneSizes => vec![KeyChord::new(KeyCode::Char('0'), KeyModifiers::ALT)],
            Self::AcceptCompletion => vec![KeyChord::new(KeyCode::Tab, KeyModifiers::NONE)],
            Self::NextCompletion => vec![KeyChord::new(KeyCode::Char('n'), KeyModifiers::CONTROL)],
            Self::PrevCompletion => vec![KeyChord::new(KeyCode::Char('p'), KeyModifiers::CONTROL)],
            Self::DismissCompletion => vec![KeyChord::new(KeyCode::Esc, KeyModifiers::NONE)],
            _ => Vec::new(),
        }
    }
}

impl FromStr for BindableAction {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::from_str(s).ok_or_else(|| format!("Unknown bindable action '{s}'"))
    }
}
