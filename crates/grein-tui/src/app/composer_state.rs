#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditingQueuedTurn {
    pub thread_id: String,
    pub queue_id: String,
    pub attachment_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComposerState {
    pub input_buffer: String,
    pub cursor_position: usize,
    pub kill_ring: String,
    pub last_submitted_prompt: Option<String>,
    pub composer_scroll_y: u16,
    pub last_composer_inner_width: u16,
    pub composer_desired_col: Option<usize>,
    pub composer_autocomplete_enabled: bool,
    pub autocomplete_workspace_files: Vec<String>,
    pub autocomplete_recent_prompts: Vec<String>,
    pub composer_history: super::history::ComposerHistory,
    pub last_autocomplete_cwd: Option<String>,
    pub autocomplete_context_generation: u64,
    pub composer_completion: Option<crate::autocomplete::ActiveCompletion>,
    pub autocomplete_cache: crate::autocomplete::AutocompleteCache,
    pub composer_completion_dismissed: bool,
    pub slash_popup_idx: usize,
    pub slash_popup_dismissed: bool,
    pub pending_attachments: Vec<grein_core::ImageAttachment>,
    pub editing_queued: Option<EditingQueuedTurn>,
    pub pending_edit_originals: std::collections::HashMap<(String, String), String>,
}

impl Default for ComposerState {
    fn default() -> Self {
        Self {
            input_buffer: String::new(),
            cursor_position: 0,
            kill_ring: String::new(),
            last_submitted_prompt: None,
            composer_scroll_y: 0,
            last_composer_inner_width: 0,
            composer_desired_col: None,
            composer_autocomplete_enabled: true,
            autocomplete_workspace_files: Vec::new(),
            autocomplete_recent_prompts: Vec::new(),
            composer_history: super::history::ComposerHistory::default(),
            last_autocomplete_cwd: None,
            autocomplete_context_generation: 0,
            composer_completion: None,
            autocomplete_cache: crate::autocomplete::AutocompleteCache::default(),
            composer_completion_dismissed: false,
            slash_popup_idx: 0,
            slash_popup_dismissed: false,
            pending_attachments: Vec::new(),
            editing_queued: None,
            pending_edit_originals: std::collections::HashMap::new(),
        }
    }
}
