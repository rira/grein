use crate::engine_port::ThreadMeta;

use super::types::{App, AppAction, ThreadDisplayParts, ThreadItem};

pub fn shell_label_from_env(val: Option<&str>) -> String {
    val.map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|s| std::path::Path::new(s).file_name())
        .and_then(|n| n.to_str())
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .unwrap_or("sh")
        .to_string()
}

pub fn active_shell_label() -> String {
    let val = std::env::var("SHELL").ok();
    shell_label_from_env(val.as_deref())
}

pub fn normalize_custom_name(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn is_numbered_placeholder(title: &str, prefix: &str) -> bool {
    title
        .strip_prefix(prefix)
        .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()))
}

pub fn is_generic_agent_placeholder(title: &str) -> bool {
    let t = title.trim();
    t.is_empty()
        || t == "Main"
        || t == "Branch"
        || t == "Root"
        || t == "Untitled"
        || is_numbered_placeholder(t, "Branch ")
        || is_numbered_placeholder(t, "Root ")
}

fn looks_like_uuid(s: &str) -> bool {
    let t = s.trim();
    if t.len() < 8 {
        return false;
    }
    let hex_digits = t.bytes().filter(|b| b.is_ascii_hexdigit()).count();
    t.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
        && hex_digits >= 8
        && (t.len() >= 16 || (t.contains('-') && t.len() >= 12))
}

fn format_worktree_id(slug: &str) -> String {
    let clean = slug.trim();
    let stripped = clean.strip_prefix("worktree-").unwrap_or(clean);
    if looks_like_uuid(stripped) {
        stripped.chars().take(8).collect()
    } else if looks_like_uuid(clean) {
        clean.chars().take(8).collect()
    } else if stripped.is_empty() {
        clean.to_string()
    } else {
        stripped.to_string()
    }
}

pub(super) fn extract_worktree_cwd_parts(trimmed: &str) -> Option<(String, &str)> {
    if let Some((slug, sub)) = grein_core::paths::extract_worktree_slug_and_subpath(trimmed) {
        return Some((format_worktree_id(&slug), sub));
    }
    let clean = trimmed.trim_end_matches('/');
    if let Some(leaf) = std::path::Path::new(clean)
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|s| !s.is_empty())
    {
        if leaf.starts_with("worktree-") || looks_like_uuid(leaf) {
            return Some((format_worktree_id(leaf), ""));
        }
    }
    None
}

fn abbreviate_home_path(trimmed: &str, home_dir: Option<&str>) -> String {
    if let Some(home) = home_dir.map(str::trim).filter(|h| !h.is_empty()) {
        let home_clean = home.trim_end_matches('/');
        if trimmed == home_clean {
            return "~".to_string();
        }
        if let Some(rest) = trimmed.strip_prefix(home_clean) {
            if rest.starts_with('/') {
                return format!("~{rest}");
            }
        }
    }
    trimmed.to_string()
}

fn middle_elide_path(path: &str, max_chars: usize) -> String {
    if path.chars().count() <= max_chars {
        return path.to_string();
    }
    if let Some(rest) = path.strip_prefix("~/") {
        let segs: Vec<&str> = rest.split('/').filter(|s| !s.is_empty()).collect();
        if segs.len() >= 2 {
            let leaf = segs[segs.len() - 1];
            let candidate = format!("~/.../{leaf}");
            if candidate.chars().count() <= max_chars {
                return candidate;
            }
            let keep_leaf = max_chars.saturating_sub(6).max(3);
            let tail: String = leaf
                .chars()
                .rev()
                .take(keep_leaf)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect();
            return format!("~/.../{tail}");
        }
    } else if path.starts_with('/') {
        let segs: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
        if segs.len() >= 3 {
            let leaf = segs[segs.len() - 1];
            let candidate = format!("/{}/.../{leaf}", segs[0]);
            if candidate.chars().count() <= max_chars {
                return candidate;
            }
            let short_candidate = format!("/.../{leaf}");
            if short_candidate.chars().count() <= max_chars {
                return short_candidate;
            }
        }
    }
    let keep_head = max_chars.saturating_sub(4).min(10);
    let keep_tail = max_chars.saturating_sub(keep_head + 3);
    let head: String = path.chars().take(keep_head).collect();
    let tail: String = path
        .chars()
        .rev()
        .take(keep_tail)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    format!("{head}...{tail}")
}

pub fn format_terminal_sidebar_cwd_with_home(
    cwd: &str,
    home_dir: Option<&str>,
    elide: bool,
) -> String {
    let trimmed = cwd.trim();
    if trimmed.is_empty() {
        return "Terminal".to_string();
    }
    if let Some((wt_id, sub)) = extract_worktree_cwd_parts(trimmed) {
        if sub.is_empty() {
            return format!("worktree: {wt_id}");
        }
        let full = format!("worktree: {wt_id}/{sub}");
        if !elide || full.chars().count() <= 24 {
            return full;
        }
        let leaf = sub
            .rsplit('/')
            .find(|s| !s.is_empty())
            .unwrap_or(sub);
        let compact = format!("worktree: {wt_id}/.../{leaf}");
        if compact.chars().count() <= 28 {
            return compact;
        }
        return format!("worktree: {wt_id}/{leaf}");
    }
    let abbrev = abbreviate_home_path(trimmed, home_dir);
    if elide {
        middle_elide_path(&abbrev, 24)
    } else {
        abbrev
    }
}

pub fn thread_display_parts_with_home(
    thread: &ThreadItem,
    meta: Option<&ThreadMeta>,
    home_dir: Option<&str>,
    elide_sidebar: bool,
) -> ThreadDisplayParts {
    let custom_name = normalize_custom_name(
        thread
            .custom_name
            .as_deref()
            .or_else(|| meta.and_then(|m| m.custom_name.as_deref())),
    );
    let is_terminal = meta.is_some_and(|m| m.kind == grein_core::ThreadKind::Terminal);
    let auto_label = if is_terminal {
        match meta
            .and_then(|m| m.cwd.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(cwd) => format_terminal_sidebar_cwd_with_home(cwd, home_dir, elide_sidebar),
            None => "Terminal".to_string(),
        }
    } else {
        let trimmed = thread.title.trim();
        if trimmed.is_empty() {
            "Untitled".to_string()
        } else {
            trimmed.to_string()
        }
    };
    ThreadDisplayParts {
        custom_name,
        auto_label,
    }
}

pub fn thread_display_parts(thread: &ThreadItem, meta: Option<&ThreadMeta>) -> ThreadDisplayParts {
    let home = std::env::var("HOME").ok();
    thread_display_parts_with_home(thread, meta, home.as_deref(), true)
}

pub fn display_thread_title(thread: &ThreadItem, meta: Option<&ThreadMeta>) -> String {
    let home = std::env::var("HOME").ok();
    let is_terminal = meta.is_some_and(|m| m.kind == grein_core::ThreadKind::Terminal);
    thread_display_parts_with_home(thread, meta, home.as_deref(), true).combined(is_terminal)
}

pub fn shorten_terminal_cwd_with_home(cwd: &str, home_dir: Option<&str>) -> String {
    let trimmed = cwd.trim();
    if let Some((wt_id, sub)) = extract_worktree_cwd_parts(trimmed) {
        if sub.is_empty() {
            return format!("⎇ {wt_id}");
        }
        return format!("⎇ {wt_id}/{sub}");
    }
    abbreviate_home_path(trimmed, home_dir)
}

pub fn shorten_terminal_cwd(cwd: &str) -> String {
    let home = std::env::var("HOME").ok();
    shorten_terminal_cwd_with_home(cwd, home.as_deref())
}

impl App {
    pub fn active_thread_id(&self) -> &str {
        &self.thread_store.active_thread_id
    }

    pub fn is_terminal_thread(&self, thread_id: &str) -> bool {
        self.thread_store.thread_meta
            .get(thread_id)
            .is_some_and(|m| m.kind == grein_core::ThreadKind::Terminal)
    }

    pub fn active_is_terminal(&self) -> bool {
        self.is_terminal_thread(&self.thread_store.active_thread_id)
    }

    pub fn is_group_thread(&self, thread_id: &str) -> bool {
        self.thread_store.thread_meta
            .get(thread_id)
            .is_some_and(|m| m.kind == grein_core::ThreadKind::Group)
    }

    pub fn active_is_group(&self) -> bool {
        self.is_group_thread(&self.thread_store.active_thread_id)
    }

    pub fn terminal_exit_code(&self, thread_id: &str) -> Option<Option<i32>> {
        if let Some(&code) = self.thread_store.pty_exit_codes.get(thread_id) {
            Some(code)
        } else {
            self.thread_store.pty_screens
                .get(thread_id)
                .filter(|s| s.exited)
                .map(|s| s.exit_code)
        }
    }

    pub fn is_terminal_exited(&self, thread_id: &str) -> bool {
        self.terminal_exit_code(thread_id).is_some()
    }

    pub(super) fn find_existing_terminal_for(&self, target_id: &str) -> Option<String> {
        if self.is_terminal_thread(target_id) {
            return Some(target_id.to_string());
        }
        let mut candidates: Vec<&str> = self
            .thread_store.threads
            .iter()
            .filter_map(|t| {
                let meta = self.thread_store.thread_meta.get(&t.id)?;
                (meta.kind == grein_core::ThreadKind::Terminal
                    && meta.parent_thread_id.as_deref() == Some(target_id))
                .then_some(t.id.as_str())
            })
            .collect();
        if candidates.is_empty() {
            let mut meta_ids: Vec<&str> = self
                .thread_store.thread_meta
                .values()
                .filter(|m| {
                    m.kind == grein_core::ThreadKind::Terminal
                        && m.parent_thread_id.as_deref() == Some(target_id)
                })
                .map(|m| m.thread_id.as_str())
                .collect();
            meta_ids.sort_unstable();
            candidates = meta_ids;
        }
        candidates
            .iter()
            .rev()
            .copied()
            .find(|id| !self.is_terminal_exited(id))
            .or_else(|| candidates.last().copied())
            .map(str::to_string)
    }

    pub fn active_subagent_strip_height(&self) -> u16 {
        if !self.ui_prefs.chrome_visibility.show_subagents {
            return 0;
        }
        let sub_count = self
            .thread_store
            .thread_subagents
            .get(&self.thread_store.active_thread_id)
            .map_or(0, Vec::len);
        crate::layout::subagent_strip_height(sub_count)
    }

    pub fn current_terminal_dims_or_default(&self) -> (u16, u16) {
        if self.interaction.terminal_pane_size.0 >= 1 && self.interaction.terminal_pane_size.1 >= 1 {
            return self.interaction.terminal_pane_size;
        }
        if let Some(area) = self.interaction.last_frame_area {
            let strip_h = self.active_subagent_strip_height();
            let layout = crate::render::compute_app_layout(self, area, strip_h, true);
            let term = layout.transcript_area;
            let cols = if self.ui_prefs.sidebar_hidden {
                term.width
            } else {
                term.width.saturating_sub(2)
            };
            let rows = term.height.saturating_sub(2);
            if rows >= 1 && cols >= 1 {
                return (rows, cols);
            }
        }
        (24, 80)
    }

    pub(crate) fn maybe_request_pty_snapshot(&mut self, thread_id: &str) {
        if !self.is_terminal_thread(thread_id) || self.thread_store.pty_screens.contains_key(thread_id) {
            return;
        }
        let already_queued = self.pending_actions.iter().any(|a| {
            matches!(a, AppAction::PtySnapshot { thread_id: tid, .. } if tid == thread_id)
        });
        if already_queued {
            return;
        }
        let (rows, cols) = super::pty_resize::pty_dims_for_thread(self, thread_id);
        self.pending_actions.push_back(AppAction::PtySnapshot {
            thread_id: thread_id.to_string(),
            rows,
            cols,
        });
    }

    pub(crate) fn maybe_queue_terminal_resize(&mut self) {
        if self.split.is_split() {
            super::pty_resize::queue_split_terminal_resizes(self);
            return;
        }
        if !self.active_is_terminal() {
            return;
        }
        let Some(area) = self.interaction.last_frame_area else {
            return;
        };
        let strip_h = self.active_subagent_strip_height();
        let layout = crate::render::compute_app_layout(self, area, strip_h, true);
        let term = layout.transcript_area;
        let cols = if self.ui_prefs.sidebar_hidden {
            term.width
        } else {
            term.width.saturating_sub(2)
        };
        let rows = term.height.saturating_sub(2);
        if rows >= 1 && cols >= 1 {
            self.interaction.terminal_pane_size = (rows, cols);
            let active_id = self.thread_store.active_thread_id.clone();
            super::pty_resize::queue_pty_resize_if_changed(self, &active_id, rows, cols);
        }
    }

    pub(crate) fn terminal_scroll_page_lines(&self) -> isize {
        let (rows, _) = self.current_terminal_dims_or_default();
        (rows.saturating_sub(1) / 2).max(5) as isize
    }

    pub(crate) fn queue_autocomplete_context_fetch(&mut self, cwd: Option<String>) {
        self.composer.autocomplete_context_generation =
            self.composer.autocomplete_context_generation.wrapping_add(1);
        let generation = self.composer.autocomplete_context_generation;
        self.pending_actions
            .retain(|a| !matches!(a, AppAction::FetchAutocompleteContext { .. }));
        self.pending_actions
            .push_back(AppAction::FetchAutocompleteContext { cwd, generation });
    }

    pub(crate) fn refresh_autocomplete_context_for_active(&mut self, prev_cwd: Option<String>) {
        let active_id = self.thread_store.active_thread_id.clone();
        let active_is_agent =
            !self.is_terminal_thread(&active_id) && !self.is_group_thread(&active_id);
        if !active_is_agent {
            return;
        }
        let new_cwd = self.effective_thread_cwd(&active_id);
        if new_cwd != prev_cwd {
            self.composer.autocomplete_workspace_files.clear();
            self.composer.composer_completion = None;
            self.composer.last_autocomplete_cwd = new_cwd.clone();
            self.queue_autocomplete_context_fetch(new_cwd);
        }
    }

    pub(crate) fn dispatch_create_terminal(
        &mut self,
        parent_thread_id: Option<String>,
        cwd: Option<String>,
    ) {
        let (rows, cols) = self.current_terminal_dims_or_default();
        self.interaction.status_notice = None;
        self.pending_actions.push_back(AppAction::CreateTerminal {
            parent_thread_id,
            title: None,
            cwd,
            rows,
            cols,
        });
    }

    pub fn switch_thread(&mut self, thread_id: impl Into<String>) {
        let prev_thread_id = self.thread_store.active_thread_id.clone();
        let target_thread = thread_id.into();
        let prev_is_agent = !self.is_terminal_thread(&self.thread_store.active_thread_id)
            && !self.is_group_thread(&self.thread_store.active_thread_id);
        let prev_cwd = if prev_is_agent {
            let c = self.effective_thread_cwd(&self.thread_store.active_thread_id);
            self.composer.last_autocomplete_cwd = c.clone();
            c
        } else {
            self.composer.last_autocomplete_cwd.clone()
        };
        self.interaction.rename_prompt = None;
        self.composer.composer_history.reset_navigation();
        self.composer.composer_desired_col = None;
        self.interaction.pending_g_prefix = false;
        self.clear_pane_selection();
        self.interaction.queued_strip_hit_map = None;
        if target_thread != self.thread_store.active_thread_id {
            self.interaction.transcript_search.clear();
        }
        self.thread_store.thread_drafts
            .insert(self.thread_store.active_thread_id.clone(), self.composer.input_buffer.clone());
        let current_attachments = std::mem::take(&mut self.composer.pending_attachments);
        if current_attachments.is_empty() {
            self.thread_store.thread_pending_attachments
                .remove(&self.thread_store.active_thread_id);
        } else {
            self.thread_store.thread_pending_attachments
                .insert(self.thread_store.active_thread_id.clone(), current_attachments);
        }
        self.thread_store.thread_transcripts.insert(
            self.thread_store.active_thread_id.clone(),
            self.thread_store.active_transcript_md.clone(),
        );
        self.thread_store.active_thread_id = target_thread;
        let next_thread_id = self.thread_store.active_thread_id.clone();
        self.record_last_visited_child_for_switch(&prev_thread_id, &next_thread_id);
        let restored = self
            .thread_store.thread_drafts
            .get(&self.thread_store.active_thread_id)
            .cloned()
            .unwrap_or_default();
        self.composer.input_buffer = restored;
        self.composer.cursor_position = self.composer.input_buffer.len();
        self.composer.pending_attachments = self
            .thread_store.thread_pending_attachments
            .remove(&self.thread_store.active_thread_id)
            .unwrap_or_default();
        self.thread_store.active_transcript_md = self
            .thread_store.thread_transcripts
            .get(&self.thread_store.active_thread_id)
            .cloned()
            .unwrap_or_default();
        let active_id = self.thread_store.active_thread_id.clone();
        self.reset_subagent_inspector_state();
        self.reset_trace_inspector_state();
        self.reset_control_tower_state();
        self.reset_race_scorecard_state();
        self.transcript_viewport_mut(&active_id);
        self.split.sync_active_selection(active_id.clone());
        self.clear_unread_badge(&active_id);
        self.clear_copy_flash();
        self.refresh_autocomplete_context_for_active(prev_cwd);
        self.unfold_ancestors_for(&active_id);
        self.sync_anchors();
        self.select_active_thread_in_tree();
        self.sync_focus_for_active_thread();
        self.composer.composer_completion_dismissed = false;
        self.composer.slash_popup_dismissed = false;
        self.composer.slash_popup_idx = 0;
        self.sync_worktree_autocomplete(true);
        self.sync_composer_completion();
        self.maybe_request_pty_snapshot(&active_id);
        self.maybe_queue_terminal_resize();
        self.bump_paste_context_generation();
    }

    pub fn select_active_thread_in_tree(&mut self) {
        if let Some(idx) = self.thread_store.tree.nodes.iter().position(|n| {
            matches!(n, crate::ui::tree::TreeNode::Thread(t) if t.id == self.thread_store.active_thread_id)
        }) {
            self.thread_store.tree.select_index(idx);
        }
    }

    /// Queues thread deletion or records a status notice when only a single context remains.
    pub fn request_delete_thread(&mut self, thread_id: impl Into<String>) {
        if self.thread_store.threads.len() <= 1 {
            self.interaction.status_notice = Some("Cannot delete the only context".to_string());
            return;
        }
        self.interaction.status_notice = None;
        self.pending_actions
            .push_back(AppAction::DeleteThread(thread_id.into()));
    }

    pub(crate) fn request_join_thread(
        &mut self,
        source_thread_id: String,
        summary: Option<String>,
    ) {
        if self.is_group_thread(&source_thread_id) {
            self.interaction.status_notice = Some("Cannot join a group folder".to_string());
            return;
        }
        let target_thread_id = self.resolve_merge_target(&source_thread_id);
        if target_thread_id.is_empty() {
            self.interaction.status_notice = Some("Cannot join a root context (no parent branch)".to_string());
            return;
        }
        if self.is_group_thread(&target_thread_id) {
            self.interaction.status_notice =
                Some("Cannot join into a group folder (parent is a group)".to_string());
            return;
        }
        self.interaction.status_notice = None;
        self.pending_actions.push_back(AppAction::MergeBranch {
            source_thread_id,
            target_thread_id,
            summary,
        });
    }

    fn thread_title_or_empty(&self, thread_id: &str) -> String {
        self.thread_store.threads
            .iter()
            .find(|t| t.id == thread_id)
            .map(|t| t.title.clone())
            .unwrap_or_default()
    }

    pub fn inspect_subagent(
        &mut self,
        parent_id: impl Into<String>,
        subagent_id: impl Into<String>,
    ) {
        let parent_id = parent_id.into();
        let subagent_id = subagent_id.into();
        let next = Some((parent_id.clone(), subagent_id.clone()));
        if self.interaction.inspected_subagent != next {
            self.reset_trace_inspector_state();
            self.reset_control_tower_state();
            self.reset_race_scorecard_state();
            self.reset_subagent_inspector_state();
            self.interaction.inspected_subagent = next;
            self.queue_subagent_transcript_fetch(&parent_id, &subagent_id, false);
            crate::runner::rebuild_tree_nodes(self);
        } else if self.interaction.inspected_subagent_snapshot.is_none() {
            self.queue_subagent_transcript_fetch(&parent_id, &subagent_id, false);
        }
        if let Some(idx) = self.thread_store.tree.nodes.iter().position(|n| {
            matches!(
                n,
                crate::ui::tree::TreeNode::Subagent {
                    parent_thread_id,
                    subagent_id: sid,
                    ..
                } if parent_thread_id == &parent_id && sid == &subagent_id
            )
        }) {
            self.thread_store.tree.select_index(idx);
        }
    }

    pub fn clear_inspected_subagent(&mut self) {
        if self.interaction.inspected_subagent.is_some() {
            self.reset_subagent_inspector_state();
            crate::runner::rebuild_tree_nodes(self);
        }
    }

    pub fn clear_thread_subagents_state(&mut self, thread_id: &str) {
        self.thread_store.thread_subagents.remove(thread_id);
        self.interaction.expanded_subagent_groups.remove(thread_id);
        self.interaction
            .subagent_transcript_seqs
            .retain(|(tid, _), _| tid != thread_id);
        self.interaction
            .subagent_transcript_generations
            .retain(|(tid, _), _| tid != thread_id);
        self.interaction
            .subagent_latest_dispatch_ids
            .retain(|(tid, _), _| tid != thread_id);
        self.interaction
            .subagent_pending_deltas
            .retain(|(tid, _), _| tid != thread_id);
        if self
            .interaction
            .subagent_fetch_watermark
            .as_ref()
            .is_some_and(|((tid, _), _, _)| tid == thread_id)
        {
            self.interaction.subagent_fetch_watermark = None;
        }
        if self
            .interaction
            .inspected_subagent
            .as_ref()
            .is_some_and(|(p, _)| p == thread_id)
        {
            self.exit_subagent_inspector();
        }
    }

    pub(crate) fn selected_tree_is_virtual_subagent(&self) -> bool {
        self.interaction.focused_pane == super::types::FocusedPane::Tree
            && self.worktree_panel.sidebar_view == super::types::SidebarView::Grein
            && self.thread_store.tree.selected_index().is_some_and(|idx| {
                matches!(
                    self.thread_store.tree.nodes.get(idx),
                    Some(
                        crate::ui::tree::TreeNode::Subagent { .. }
                            | crate::ui::tree::TreeNode::SubagentGroup { .. }
                    )
                )
            })
    }

    pub(crate) fn guard_virtual_subagent_mutation(&mut self) -> bool {
        if self.selected_tree_is_virtual_subagent() {
            self.set_persistent_notice("Subagent rows are read-only — select a thread first");
            true
        } else {
            false
        }
    }

    pub(super) fn selected_tree_thread_info(&self) -> (String, String) {
        let selected_id = self
            .thread_store.tree
            .selected_index()
            .and_then(|idx| self.thread_store.tree.nodes.get(idx))
            .map(|node| match node {
                crate::ui::tree::TreeNode::Thread(t) => t.id.clone(),
                crate::ui::tree::TreeNode::Anchor(a) => a.thread_id.clone(),
                crate::ui::tree::TreeNode::Subagent {
                    parent_thread_id, ..
                }
                | crate::ui::tree::TreeNode::SubagentGroup {
                    parent_thread_id, ..
                } => parent_thread_id.clone(),
            })
            .unwrap_or_else(|| self.thread_store.active_thread_id.clone());
        let title = self
            .thread_store.tree
            .selected_index()
            .and_then(|idx| self.thread_store.tree.nodes.get(idx))
            .and_then(|node| match node {
                crate::ui::tree::TreeNode::Thread(t) => Some(t.title.clone()),
                crate::ui::tree::TreeNode::Anchor(_)
                | crate::ui::tree::TreeNode::Subagent { .. }
                | crate::ui::tree::TreeNode::SubagentGroup { .. } => None,
            })
            .unwrap_or_else(|| self.thread_title_or_empty(&selected_id));
        (selected_id, title)
    }

    pub(crate) fn resolve_merge_target(&self, source_thread_id: &str) -> String {
        self.thread_store.thread_meta
            .get(source_thread_id)
            .and_then(|m| m.parent_thread_id.as_deref())
            .unwrap_or("")
            .to_string()
    }

    pub fn is_thread_busy(&self, thread_id: &str) -> bool {
        self.thread_store.cancelling_threads.contains_key(thread_id)
            || matches!(
                self.thread_store
                    .thread_statuses
                    .get(thread_id)
                    .map(String::as_str),
                Some("streaming" | "executing" | "thinking" | "connecting" | "waiting" | "cancelling")
            )
    }

    pub fn active_thread_is_busy(&self) -> bool {
        self.is_thread_busy(&self.thread_store.active_thread_id)
    }

    pub fn thread_has_queued_or_paused(&self, thread_id: &str) -> bool {
        self.thread_store.thread_queue_paused.contains(thread_id)
            || self
                .thread_store
                .thread_queued_turns
                .get(thread_id)
                .is_some_and(|q| !q.is_empty())
    }

    pub(crate) fn next_local_queue_id(&mut self) -> String {
        self.thread_store.next_local_queue_seq =
            self.thread_store.next_local_queue_seq.wrapping_add(1);
        format!("local-pending-{}", self.thread_store.next_local_queue_seq)
    }

    pub(crate) fn has_composer_draft_for(&self, thread_id: &str) -> bool {
        if thread_id == self.thread_store.active_thread_id {
            !self.composer.input_buffer.is_empty() || !self.composer.pending_attachments.is_empty()
        } else {
            self.thread_store
                .thread_drafts
                .get(thread_id)
                .is_some_and(|d| !d.is_empty())
                || self
                    .thread_store
                    .thread_pending_attachments
                    .get(thread_id)
                    .is_some_and(|a| !a.is_empty())
        }
    }

    pub(crate) fn pop_queued_prompt_by_id(&mut self, thread_id: &str, queue_id: &str) -> bool {
        let Some(items) = self.thread_store.thread_queued_turns.get(thread_id) else {
            return false;
        };
        if !items.iter().any(|i| i.queue_id == queue_id) {
            return false;
        }
        if self.has_composer_draft_for(thread_id) {
            self.set_persistent_notice(
                "Clear or send current draft before recalling a queued prompt",
            );
            return false;
        }
        if self.pending_actions.iter().any(|a| {
            matches!(
                a,
                AppAction::PopQueuedPrompt {
                    thread_id: tid,
                    queue_id: qid,
                } if tid == thread_id && qid == queue_id
            )
        }) {
            return false;
        }
        self.pending_actions.push_back(AppAction::PopQueuedPrompt {
            thread_id: thread_id.to_string(),
            queue_id: queue_id.to_string(),
        });
        true
    }

    pub(crate) fn pop_latest_queued_prompt_for_active(&mut self) -> bool {
        let active_id = self.thread_store.active_thread_id.clone();
        let Some(queue_id) = self
            .thread_store
            .thread_queued_turns
            .get(&active_id)
            .and_then(|q| q.last())
            .map(|item| item.queue_id.clone())
        else {
            return false;
        };
        self.pop_queued_prompt_by_id(&active_id, &queue_id)
    }

    pub(crate) fn resume_turn_queue_for(&mut self, thread_id: &str) -> bool {
        if !self.thread_has_queued_or_paused(thread_id) {
            return false;
        }
        self.thread_store.thread_queue_paused.remove(thread_id);
        self.pending_actions.push_back(AppAction::ResumeTurnQueue {
            thread_id: thread_id.to_string(),
        });
        self.set_positive_toast("Resuming queued turns");
        true
    }

    pub fn selected_or_active_thread_id(&self) -> String {
        if self.interaction.focused_pane == super::types::FocusedPane::Tree
            && self.worktree_panel.sidebar_view == super::types::SidebarView::Grein
        {
            let sel = self.selected_tree_thread_info().0;
            if !sel.is_empty() {
                return sel;
            }
        }
        self.thread_store.active_thread_id.clone()
    }

    pub fn display_parts_for_elided(
        &self,
        thread_id: &str,
        fallback_title: &str,
        elide_sidebar: bool,
    ) -> ThreadDisplayParts {
        let home = std::env::var_os("HOME");
        let home_str = home.as_deref().and_then(|h| h.to_str());
        self.display_parts_for_with_home(thread_id, fallback_title, home_str, elide_sidebar)
    }

    pub fn display_parts_for_item_with_home(
        &self,
        item: &ThreadItem,
        home_dir: Option<&str>,
        elide_sidebar: bool,
    ) -> ThreadDisplayParts {
        let thread_id = item.id.as_str();
        let pty_cwd = self
            .thread_store.pty_screens
            .get(thread_id)
            .and_then(|s| s.cwd.as_deref());
        let meta = self.thread_store.thread_meta.get(thread_id);
        match (meta, pty_cwd) {
            (Some(m), Some(cwd)) if m.cwd.as_deref().is_none_or(|c| c.trim().is_empty()) => {
                let mut patched = m.clone();
                patched.cwd = Some(cwd.to_string());
                thread_display_parts_with_home(item, Some(&patched), home_dir, elide_sidebar)
            }
            (Some(m), _) => {
                thread_display_parts_with_home(item, Some(m), home_dir, elide_sidebar)
            }
            (None, Some(cwd))
                if item.title.trim() == "Terminal" || item.title.trim().is_empty() =>
            {
                let synth = ThreadMeta {
                    thread_id: thread_id.to_string(),
                    parent_thread_id: None,
                    inherited_turn_count: 0,
                    merged: false,
                    kind: grein_core::ThreadKind::Terminal,
                    cwd: Some(cwd.to_string()),
                    git_branch: None,
                    git_remote: None,
                    git_dirty: 0,
                    custom_name: None,
                    agent_provider: None,
                    workspace_root: None,
                    ..ThreadMeta::default()
                };
                thread_display_parts_with_home(item, Some(&synth), home_dir, elide_sidebar)
            }
            (None, _) => thread_display_parts_with_home(item, None, home_dir, elide_sidebar),
        }
    }

    pub fn display_parts_for_with_home(
        &self,
        thread_id: &str,
        fallback_title: &str,
        home_dir: Option<&str>,
        elide_sidebar: bool,
    ) -> ThreadDisplayParts {
        if let Some(item) = self.thread_store.threads.iter().find(|t| t.id == thread_id) {
            self.display_parts_for_item_with_home(item, home_dir, elide_sidebar)
        } else {
            let synth_item = ThreadItem {
                id: thread_id.to_string(),
                title: fallback_title.to_string(),
                custom_name: None,
                anchors: Vec::new(),
            };
            self.display_parts_for_item_with_home(&synth_item, home_dir, elide_sidebar)
        }
    }

    pub fn display_title_for_with_home(
        &self,
        thread_id: &str,
        fallback_title: &str,
        home_dir: Option<&str>,
    ) -> String {
        let parts = self.display_parts_for_with_home(thread_id, fallback_title, home_dir, true);
        let is_terminal = self.is_terminal_thread(thread_id);
        parts.combined(is_terminal)
    }

    pub fn display_title_for_item_with_home(
        &self,
        item: &ThreadItem,
        home_dir: Option<&str>,
    ) -> String {
        let parts = self.display_parts_for_item_with_home(item, home_dir, true);
        let is_terminal = self.is_terminal_thread(&item.id);
        parts.combined(is_terminal)
    }

    pub fn sidebar_row_label_width_with_home(
        &self,
        item: &ThreadItem,
        depth: usize,
        home_dir: Option<&str>,
    ) -> usize {
        let is_terminal = self.is_terminal_thread(&item.id);
        let is_group = self.is_group_thread(&item.id);
        if !is_terminal && !is_group && depth == 0 {
            let parts = self.display_parts_for_item_with_home(item, home_dir, true);
            let labels = super::workspace_label::compute_root_agent_sidebar_labels(
                &parts,
                self.thread_store.thread_meta.get(&item.id),
                depth,
                home_dir,
            );
            use unicode_width::UnicodeWidthStr;
            labels.primary.width()
                + labels
                    .secondary_title
                    .as_deref()
                    .map_or(0, UnicodeWidthStr::width)
                + labels
                    .workspace_suffix
                    .as_deref()
                    .map_or(0, UnicodeWidthStr::width)
        } else {
            use unicode_width::UnicodeWidthStr;
            self.display_title_for_item_with_home(item, home_dir)
                .width()
        }
    }

    pub fn display_title_for(&self, thread_id: &str, fallback_title: &str) -> String {
        let home = std::env::var_os("HOME");
        let home_str = home.as_deref().and_then(|h| h.to_str());
        self.display_title_for_with_home(thread_id, fallback_title, home_str)
    }
}
