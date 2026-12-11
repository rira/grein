use std::collections::HashSet;

use crate::engine_port::WorktreeEntry;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SidebarView {
    #[default]
    Grein,
    Worktrees,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorktreeRow {
    RepoHeader {
        repo_root: String,
        repo_name: String,
        count: usize,
        collapsed: bool,
    },
    Entry(WorktreeEntry),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorktreeAutocompleteItem {
    CreateNew,
    Existing(WorktreeEntry),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingWorktreeDelete {
    pub path: String,
    pub label: String,
    pub dirty_count: usize,
    pub attached_count: usize,
    pub force: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WorktreePanelState {
    pub sidebar_view: SidebarView,
    pub worktrees: Vec<WorktreeEntry>,
    pub worktree_selected_idx: usize,
    pub worktree_scroll_offset: usize,
    pub collapsed_worktree_repos: HashSet<String>,
    pub worktree_filter_active: bool,
    pub worktree_filter_query: String,
    pub worktree_filter_cursor: usize,
    pub worktree_autocomplete_open: bool,
    pub worktree_autocomplete_idx: usize,
    pub worktree_list_in_flight: bool,
    pub worktree_diff_path: Option<String>,
    pub worktree_diff_preview: String,
    pub worktree_diff_scroll: usize,
    pub worktree_diff_max_scroll: usize,
    pub worktree_diff_in_flight: Option<String>,
}
