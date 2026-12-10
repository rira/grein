use std::cmp::Reverse;
use std::collections::HashSet;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use grein_core::ThreadKind;

use crate::fuzzy::{FuzzyMatcher, UnicodeDpFuzzyMatcher};
use crate::runner::compute_ordered_thread_indices;
use crate::split::SlotId;

use super::dopamine::UnreadBadge;
use super::editing::{clamp_char_boundary, is_altgr_char, is_paste_key, prev_word_boundary};
use super::types::App;
use super::workspace_label::root_workspace_label_with_home;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuickSwitcherKind {
    Agent,
    Terminal,
    Group,
}

impl QuickSwitcherKind {
    pub fn from_thread_kind(kind: ThreadKind) -> Self {
        match kind {
            ThreadKind::Agent => Self::Agent,
            ThreadKind::Terminal => Self::Terminal,
            ThreadKind::Group => Self::Group,
        }
    }

    pub fn keywords(self) -> &'static [&'static str] {
        match self {
            Self::Agent => &["agent"],
            Self::Terminal => &["shell", "terminal", "term"],
            Self::Group => &["group", "folder"],
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuickSwitcherStatus {
    Idle,
    Streaming,
    Executing,
    Thinking,
    Permission,
    Error,
}

impl QuickSwitcherStatus {
    pub fn is_running(self) -> bool {
        matches!(self, Self::Streaming | Self::Executing | Self::Thinking)
    }

    pub fn is_attention(self) -> bool {
        matches!(self, Self::Permission | Self::Error)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuickSwitcherItem {
    pub thread_id: String,
    pub kind: QuickSwitcherKind,
    pub display_title: String,
    pub workspace_label: Option<String>,
    pub group_label: Option<String>,
    pub git_branch: Option<String>,
    pub agent_provider: Option<String>,
    pub status: QuickSwitcherStatus,
    pub terminal_exit_code: Option<Option<i32>>,
    pub unread_badge: Option<UnreadBadge>,
    pub pinned_slot: Option<SlotId>,
    pub is_active: bool,
    pub depth: usize,
    pub tree_order: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuickSwitcherMatch<'a> {
    pub item: &'a QuickSwitcherItem,
    pub score: i32,
    pub title_positions: Vec<usize>,
    pub branch_positions: Vec<usize>,
    pub provider_positions: Vec<usize>,
    pub workspace_positions: Vec<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct QuickSwitcherModal {
    pub query: String,
    pub cursor: usize,
    pub items: Vec<QuickSwitcherItem>,
    pub selected_idx: usize,
    pub scroll_offset: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MatchedField {
    Title,
    Branch,
    Provider,
    Workspace,
    Group,
    Kind,
}

fn push_sorted_unique(dst: &mut Vec<usize>, positions: &[usize]) {
    if positions.is_empty() {
        return;
    }
    dst.extend_from_slice(positions);
    dst.sort_unstable();
    dst.dedup();
}

fn score_token_against_item(
    matcher: &UnicodeDpFuzzyMatcher,
    item: &QuickSwitcherItem,
    token: &str,
) -> Option<(i32, MatchedField, Vec<usize>)> {
    let tok_low = token.to_ascii_lowercase();
    let mut best: Option<(i32, MatchedField, Vec<usize>)> = None;

    let mut consider = |score: i32, field: MatchedField, positions: Vec<usize>| {
        if best.as_ref().is_none_or(|(b_score, _, _)| score > *b_score) {
            best = Some((score, field, positions));
        }
    };

    if let Some(m) = matcher.match_text(&item.display_title, token) {
        let title_low = item.display_title.to_ascii_lowercase();
        let mut s = m.score + 1_000;
        if title_low.starts_with(&tok_low) {
            s += 300;
        } else if title_low.contains(&tok_low) {
            s += 150;
        }
        consider(s, MatchedField::Title, m.positions);
    }

    if let Some(branch) = item.git_branch.as_deref() {
        if let Some(m) = matcher.match_text(branch, token) {
            let mut s = m.score + 320;
            if branch.to_ascii_lowercase().contains(&tok_low) {
                s += 80;
            }
            consider(s, MatchedField::Branch, m.positions);
        }
    }

    if let Some(provider) = item.agent_provider.as_deref() {
        if let Some(m) = matcher.match_text(provider, token) {
            let mut s = m.score + 260;
            if provider.to_ascii_lowercase().starts_with(&tok_low) {
                s += 60;
            }
            consider(s, MatchedField::Provider, m.positions);
        }
    }

    if let Some(ws) = item.workspace_label.as_deref() {
        if let Some(m) = matcher.match_text(ws, token) {
            let mut s = m.score + 220;
            if ws.to_ascii_lowercase().contains(&tok_low) {
                s += 60;
            }
            consider(s, MatchedField::Workspace, m.positions);
        }
    }

    if let Some(group) = item.group_label.as_deref() {
        if let Some(m) = matcher.match_text(group, token) {
            consider(m.score + 180, MatchedField::Group, m.positions);
        }
    }

    for &kw in item.kind.keywords() {
        if let Some(m) = matcher.match_text(kw, token) {
            let mut s = m.score + 160;
            if kw == tok_low {
                s += 60;
            }
            consider(s, MatchedField::Kind, m.positions);
        }
    }

    best
}

fn score_item_multi_token<'a>(
    matcher: &UnicodeDpFuzzyMatcher,
    item: &'a QuickSwitcherItem,
    tokens: &[&str],
) -> Option<QuickSwitcherMatch<'a>> {
    let mut total_score = 0i32;
    let mut title_positions = Vec::new();
    let mut branch_positions = Vec::new();
    let mut provider_positions = Vec::new();
    let mut workspace_positions = Vec::new();

    for &tok in tokens {
        let (tok_score, field, positions) = score_token_against_item(matcher, item, tok)?;
        total_score = total_score.saturating_add(tok_score);
        match field {
            MatchedField::Title => push_sorted_unique(&mut title_positions, &positions),
            MatchedField::Branch => push_sorted_unique(&mut branch_positions, &positions),
            MatchedField::Provider => push_sorted_unique(&mut provider_positions, &positions),
            MatchedField::Workspace => push_sorted_unique(&mut workspace_positions, &positions),
            MatchedField::Group | MatchedField::Kind => {}
        }
    }

    Some(QuickSwitcherMatch {
        item,
        score: total_score,
        title_positions,
        branch_positions,
        provider_positions,
        workspace_positions,
    })
}

impl QuickSwitcherModal {
    pub fn filtered_matches(&self) -> Vec<QuickSwitcherMatch<'_>> {
        let tokens: Vec<&str> = self.query.split_whitespace().collect();
        if tokens.is_empty() {
            return self
                .items
                .iter()
                .map(|item| QuickSwitcherMatch {
                    item,
                    score: 0,
                    title_positions: Vec::new(),
                    branch_positions: Vec::new(),
                    provider_positions: Vec::new(),
                    workspace_positions: Vec::new(),
                })
                .collect();
        }

        let matcher = UnicodeDpFuzzyMatcher;
        let mut matched: Vec<QuickSwitcherMatch<'_>> = self
            .items
            .iter()
            .filter_map(|item| score_item_multi_token(&matcher, item, &tokens))
            .collect();

        matched.sort_by_key(|m| (Reverse(m.score), m.item.tree_order));
        matched
    }

    pub fn clamp_selection(&mut self) {
        let len = self.filtered_matches().len();
        if len == 0 {
            self.selected_idx = 0;
            self.scroll_offset = 0;
        } else {
            self.selected_idx = self.selected_idx.min(len - 1);
        }
    }

    pub fn selected_thread_id(&self) -> Option<&str> {
        let matches = self.filtered_matches();
        matches
            .get(self.selected_idx)
            .map(|m| m.item.thread_id.as_str())
    }
}

impl App {
    fn resolve_thread_status_for_switcher(&self, thread_id: &str) -> QuickSwitcherStatus {
        if self.thread_has_pending_permission(thread_id) {
            return QuickSwitcherStatus::Permission;
        }
        match self
            .thread_statuses
            .get(thread_id)
            .map(String::as_str)
            .unwrap_or("idle")
        {
            "streaming" => QuickSwitcherStatus::Streaming,
            "executing" => QuickSwitcherStatus::Executing,
            "thinking" => QuickSwitcherStatus::Thinking,
            "permission" | "permission_required" => QuickSwitcherStatus::Permission,
            "error" => QuickSwitcherStatus::Error,
            _ => QuickSwitcherStatus::Idle,
        }
    }

    fn resolve_ancestor_group_and_workspace(
        &self,
        thread_id: &str,
        home_dir: Option<&str>,
    ) -> (Option<String>, Option<String>) {
        let direct_ws = root_workspace_label_with_home(self.thread_meta.get(thread_id), home_dir);
        let mut group_label: Option<String> = None;
        let mut fallback_ws: Option<String> = None;
        let mut visited = HashSet::new();
        let mut cur = self
            .thread_meta
            .get(thread_id)
            .and_then(|m| m.parent_thread_id.as_deref())
            .map(str::to_string);

        while let Some(pid) = cur {
            if !visited.insert(pid.clone()) {
                break;
            }
            if group_label.is_none() && self.is_group_thread(&pid) {
                let title = self.display_title_for_with_home(&pid, &pid, home_dir);
                if !title.trim().is_empty() {
                    group_label = Some(title);
                }
            }
            if fallback_ws.is_none() {
                fallback_ws = root_workspace_label_with_home(self.thread_meta.get(&pid), home_dir);
            }
            cur = self
                .thread_meta
                .get(&pid)
                .and_then(|m| m.parent_thread_id.as_deref())
                .map(str::to_string);
        }

        (direct_ws.or(fallback_ws), group_label)
    }

    pub(crate) fn collect_quick_switcher_items(&self) -> Vec<QuickSwitcherItem> {
        let home_os = std::env::var_os("HOME");
        let home_dir = home_os.as_deref().and_then(|s| s.to_str());
        let ordered = compute_ordered_thread_indices(&self.threads, &self.thread_meta);
        let mut items = Vec::with_capacity(ordered.len());

        for (tree_order, (thread_idx, depth)) in ordered.into_iter().enumerate() {
            let thread = &self.threads[thread_idx];
            let meta = self.thread_meta.get(&thread.id);
            let kind = meta
                .map(|m| QuickSwitcherKind::from_thread_kind(m.kind))
                .unwrap_or(QuickSwitcherKind::Agent);
            let display_title = self.display_title_for_item_with_home(thread, home_dir);
            let (workspace_label, group_label) =
                self.resolve_ancestor_group_and_workspace(&thread.id, home_dir);
            let git_branch = meta
                .and_then(|m| m.git_branch.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let agent_provider = (kind == QuickSwitcherKind::Agent)
                .then(|| {
                    meta.and_then(|m| m.agent_provider.as_deref())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                })
                .flatten();
            let status = self.resolve_thread_status_for_switcher(&thread.id);
            let terminal_exit_code =
                (kind == QuickSwitcherKind::Terminal).then(|| self.terminal_exit_code(&thread.id)).flatten();
            let unread_badge = self.effective_unread_badge(&thread.id);
            let pinned_slot = self.split.pinned_slot_for_thread(&thread.id);
            let is_active = self.active_thread_id == thread.id;

            items.push(QuickSwitcherItem {
                thread_id: thread.id.clone(),
                kind,
                display_title,
                workspace_label,
                group_label,
                git_branch,
                agent_provider,
                status,
                terminal_exit_code,
                unread_badge,
                pinned_slot,
                is_active,
                depth,
                tree_order,
            });
        }

        items
    }

    pub fn open_quick_switcher(&mut self) {
        self.open_quick_switcher_with_query("");
    }

    pub fn open_quick_switcher_with_query(&mut self, query: &str) {
        let clean_query = query.trim().to_string();
        let cursor = clean_query.len();
        let items = self.collect_quick_switcher_items();
        self.prepare_for_modal();
        self.status_notice = None;
        self.quick_switcher = Some(QuickSwitcherModal {
            query: clean_query,
            cursor,
            items,
            selected_idx: 0,
            scroll_offset: 0,
        });
    }

    pub(super) fn paste_into_quick_switcher(&mut self, text: &str) -> bool {
        let Some(ref mut modal) = self.quick_switcher else {
            return false;
        };
        let single_line: String = text.chars().filter(|&c| c != '\r' && c != '\n').collect();
        if single_line.is_empty() {
            return true;
        }
        let pos = clamp_char_boundary(&modal.query, modal.cursor);
        modal.query.insert_str(pos, &single_line);
        modal.cursor = pos + single_line.len();
        modal.selected_idx = 0;
        modal.scroll_offset = 0;
        modal.clamp_selection();
        true
    }

    pub(super) fn handle_key_quick_switcher(&mut self, key: KeyEvent) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);

        if matches!(
            (key.code, ctrl, alt),
            (KeyCode::Esc, false, false) | (KeyCode::Char('c' | 'C'), true, false)
        ) {
            self.quick_switcher = None;
            return;
        }

        if is_paste_key(key) {
            self.paste_from_clipboard();
            return;
        }

        if (key.code == KeyCode::Enter && !ctrl)
            || (key.code == KeyCode::Tab && !ctrl && !alt && !shift)
        {
            let pin = alt || key.code == KeyCode::Tab;
            let selected_id = self
                .quick_switcher
                .as_ref()
                .and_then(QuickSwitcherModal::selected_thread_id)
                .map(str::to_string);
            self.quick_switcher = None;
            if let Some(thread_id) = selected_id {
                if pin {
                    self.toggle_pin_for_thread(&thread_id);
                } else {
                    let _ = self.request_activate_thread(&thread_id, true);
                }
            }
            return;
        }

        let Some(ref mut modal) = self.quick_switcher else {
            return;
        };

        let len = modal.filtered_matches().len();
        let pos = clamp_char_boundary(&modal.query, modal.cursor);

        match (key.code, ctrl, alt) {
            (KeyCode::Up, false, false) | (KeyCode::Char('p' | 'P'), true, false)
                if !shift || key.code != KeyCode::Up =>
            {
                if len > 0 {
                    let cur = modal.selected_idx.min(len - 1);
                    modal.selected_idx = (cur + len - 1) % len;
                }
            }
            (KeyCode::Down, false, false) | (KeyCode::Char('n' | 'N'), true, false)
                if !shift || key.code != KeyCode::Down =>
            {
                if len > 0 {
                    let cur = modal.selected_idx.min(len - 1);
                    modal.selected_idx = (cur + 1) % len;
                }
            }
            (KeyCode::PageUp, false, false) => {
                if len > 0 {
                    modal.selected_idx = modal.selected_idx.saturating_sub(10);
                }
            }
            (KeyCode::PageDown, false, false) | (KeyCode::Char('d' | 'D'), true, false) => {
                if len > 0 {
                    modal.selected_idx = (modal.selected_idx + 10).min(len - 1);
                }
            }
            (KeyCode::Home, false, false) | (KeyCode::Char('a' | 'A'), true, false) => {
                modal.cursor = 0;
            }
            (KeyCode::End, false, false) | (KeyCode::Char('e' | 'E'), true, false) => {
                modal.cursor = modal.query.len();
            }
            (KeyCode::Left, false, false) if !shift && pos > 0 => {
                if let Some((idx, _)) = modal.query[..pos].char_indices().next_back() {
                    modal.cursor = idx;
                }
            }
            (KeyCode::Right, false, false) if !shift && pos < modal.query.len() => {
                if let Some(ch) = modal.query[pos..].chars().next() {
                    modal.cursor = pos + ch.len_utf8();
                }
            }
            (KeyCode::Char('u' | 'U'), true, false) => {
                if pos > 0 {
                    modal.query.drain(..pos);
                    modal.cursor = 0;
                    modal.selected_idx = 0;
                    modal.scroll_offset = 0;
                    modal.clamp_selection();
                } else if len > 0 {
                    modal.selected_idx = modal.selected_idx.saturating_sub(10);
                }
            }
            (KeyCode::Char('w' | 'W'), true, false) => {
                let start = prev_word_boundary(&modal.query, pos);
                modal.query.drain(start..pos);
                modal.cursor = start;
                modal.selected_idx = 0;
                modal.scroll_offset = 0;
                modal.clamp_selection();
            }
            (KeyCode::Backspace, false, false) if pos > 0 => {
                if let Some((idx, _)) = modal.query[..pos].char_indices().next_back() {
                    modal.query.remove(idx);
                    modal.cursor = idx;
                    modal.selected_idx = 0;
                    modal.scroll_offset = 0;
                    modal.clamp_selection();
                }
            }
            (KeyCode::Delete, false, false) if pos < modal.query.len() => {
                modal.query.remove(pos);
                modal.cursor = pos;
                modal.selected_idx = 0;
                modal.scroll_offset = 0;
                modal.clamp_selection();
            }
            (KeyCode::Char(c), _, _) if is_altgr_char(c, ctrl, alt) => {
                modal.query.insert(pos, c);
                modal.cursor = pos + c.len_utf8();
                modal.selected_idx = 0;
                modal.scroll_offset = 0;
                modal.clamp_selection();
            }
            _ => {}
        }
    }
}
