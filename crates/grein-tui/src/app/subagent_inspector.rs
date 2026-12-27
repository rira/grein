use std::collections::HashMap;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::engine_port::{SubagentSnapshot, SubagentTranscriptSnapshot};
use crate::split::SlotId;
use crate::ui::tree::TreeNode;

use super::interaction::SubagentInspectorScroll;
use super::types::{App, AppAction, FocusedPane};

impl SubagentInspectorScroll {
    pub fn apply_max_scroll(&mut self, max_scroll: usize) {
        self.max_scroll = max_scroll;
        if self.auto_follow {
            self.scroll_y = max_scroll;
        } else {
            self.scroll_y = self.scroll_y.min(max_scroll);
        }
    }

    pub fn scroll_up(&mut self, lines: usize) {
        if lines == 0 {
            return;
        }
        self.scroll_y = self.scroll_y.saturating_sub(lines);
        self.auto_follow = false;
    }

    pub fn scroll_down(&mut self, lines: usize) {
        if lines == 0 {
            return;
        }
        self.scroll_y = self.scroll_y.saturating_add(lines).min(self.max_scroll);
        if self.scroll_y >= self.max_scroll {
            self.auto_follow = true;
        }
    }

    pub fn scroll_to_top(&mut self) {
        self.scroll_y = 0;
        self.auto_follow = false;
    }

    pub fn scroll_to_bottom(&mut self) {
        self.scroll_y = self.max_scroll;
        self.auto_follow = true;
    }
}

impl App {
    pub fn is_subagent_inspector_visible(&self) -> bool {
        self.interaction.inspected_subagent.is_some() && !self.is_worktree_diff_preview()
    }

    pub fn is_single_pane_subagent_inspector_active(&self) -> bool {
        !self.split.is_split() && self.is_subagent_inspector_visible()
    }

    pub fn is_focused_subagent_inspector_active(&self) -> bool {
        self.is_subagent_inspector_visible()
            && (!self.split.is_split() || self.split.is_stage_focused())
    }

    pub(crate) fn reset_subagent_inspector_state(&mut self) {
        self.interaction.inspected_subagent = None;
        self.interaction.inspected_subagent_snapshot = None;
        self.interaction.subagent_inspector_scroll = SubagentInspectorScroll::default();
        self.interaction.subagent_fetch_in_flight = None;
        self.interaction.subagent_fetch_watermark = None;
        self.interaction.subagent_fetch_in_flight_id = None;
        self.interaction.subagent_pending_deltas.clear();
        self.interaction.subagent_snapshot_is_provisional = false;
    }

    pub(crate) fn queue_subagent_transcript_fetch(
        &mut self,
        thread_id: &str,
        subagent_id: &str,
        force_refresh: bool,
    ) {
        if thread_id.is_empty() || subagent_id.is_empty() {
            return;
        }
        let key = (thread_id.to_string(), subagent_id.to_string());
        let seq = self
            .interaction
            .subagent_transcript_seqs
            .get(&key)
            .copied()
            .unwrap_or(0);
        let gen = self
            .interaction
            .subagent_transcript_generations
            .get(&key)
            .copied()
            .unwrap_or(0);
        let already_pending = self.pending_actions.iter().any(|a| {
            matches!(
                a,
                AppAction::FetchSubagentTranscript {
                    thread_id: t,
                    subagent_id: s,
                } if t == thread_id && s == subagent_id
            )
        });
        if already_pending {
            self.interaction.subagent_fetch_dispatch_seq =
                self.interaction.subagent_fetch_dispatch_seq.wrapping_add(1);
            let dispatch_id = self.interaction.subagent_fetch_dispatch_seq;
            self.interaction.subagent_fetch_in_flight = Some(key.clone());
            self.interaction.subagent_fetch_in_flight_id = Some((key.clone(), dispatch_id));
            self.interaction
                .subagent_latest_dispatch_ids
                .insert(key.clone(), dispatch_id);
            self.interaction.subagent_fetch_watermark = Some((key, seq, gen));
            return;
        }
        if !force_refresh
            && self
                .interaction
                .subagent_fetch_in_flight
                .as_ref()
                .is_some_and(|(t, s)| t == thread_id && s == subagent_id)
        {
            return;
        }
        self.interaction.subagent_fetch_dispatch_seq =
            self.interaction.subagent_fetch_dispatch_seq.wrapping_add(1);
        let dispatch_id = self.interaction.subagent_fetch_dispatch_seq;
        self.interaction.subagent_fetch_in_flight = Some(key.clone());
        self.interaction.subagent_fetch_in_flight_id = Some((key.clone(), dispatch_id));
        self.interaction
            .subagent_latest_dispatch_ids
            .insert(key.clone(), dispatch_id);
        self.interaction.subagent_fetch_watermark = Some((key, seq, gen));
        self.pending_actions
            .push_back(AppAction::FetchSubagentTranscript {
                thread_id: thread_id.to_string(),
                subagent_id: subagent_id.to_string(),
            });
    }

    pub fn apply_subagents_listed(&mut self, subagents: HashMap<String, Vec<SubagentSnapshot>>) {
        self.thread_store.thread_subagents = subagents;
        if let Some((ref parent_id, ref subagent_id)) = self.interaction.inspected_subagent {
            let still_present = self
                .thread_store
                .thread_subagents
                .get(parent_id)
                .is_some_and(|list| list.iter().any(|s| s.id == *subagent_id));
            if still_present {
                let p = parent_id.clone();
                let s = subagent_id.clone();
                self.queue_subagent_transcript_fetch(&p, &s, false);
            } else {
                self.exit_subagent_inspector();
            }
        }
        super::tree_order::rebuild_tree_nodes(self);
    }

    pub fn apply_subagent_transcript_loaded(
        &mut self,
        thread_id: &str,
        subagent_id: &str,
        snapshot: Option<SubagentTranscriptSnapshot>,
    ) {
        self.apply_subagent_transcript_loaded_at(thread_id, subagent_id, snapshot, None);
    }

    pub fn apply_subagent_transcript_loaded_at(
        &mut self,
        thread_id: &str,
        subagent_id: &str,
        snapshot: Option<SubagentTranscriptSnapshot>,
        dispatch_meta: Option<(u64, u64, u64)>,
    ) {
        let key = (thread_id.to_string(), subagent_id.to_string());
        let latest_dispatch_id = self
            .interaction
            .subagent_latest_dispatch_ids
            .get(&key)
            .copied()
            .unwrap_or(0);
        let is_latest_dispatch = match dispatch_meta {
            Some((_, _, dispatch_id)) => dispatch_id >= latest_dispatch_id,
            None => true,
        };
        if !is_latest_dispatch {
            return;
        }
        if self
            .interaction
            .subagent_fetch_in_flight
            .as_ref()
            .is_some_and(|(t, s)| t == thread_id && s == subagent_id)
        {
            self.interaction.subagent_fetch_in_flight = None;
            self.interaction.subagent_fetch_in_flight_id = None;
        }
        let cur_seq = self
            .interaction
            .subagent_transcript_seqs
            .get(&key)
            .copied()
            .unwrap_or(0);
        let cur_gen = self
            .interaction
            .subagent_transcript_generations
            .get(&key)
            .copied()
            .unwrap_or(0);

        let watermark = match dispatch_meta {
            Some((f_seq, f_gen, _)) => {
                if is_latest_dispatch
                    && self
                        .interaction
                        .subagent_fetch_watermark
                        .as_ref()
                        .is_some_and(|(k, _, _)| k == &key)
                {
                    self.interaction.subagent_fetch_watermark = None;
                }
                Some((f_seq, f_gen))
            }
            None => {
                let matched = self
                    .interaction
                    .subagent_fetch_watermark
                    .as_ref()
                    .is_some_and(|(k, _, _)| k == &key);
                if matched {
                    self.interaction
                        .subagent_fetch_watermark
                        .take()
                        .map(|(_, s, g)| (s, g))
                } else {
                    None
                }
            }
        };

        let is_currently_inspected = self
            .interaction
            .inspected_subagent
            .as_ref()
            .is_some_and(|(t, s)| t == thread_id && s == subagent_id);
        let empty_provisional_only = self.interaction.subagent_snapshot_is_provisional
            && self
                .interaction
                .inspected_subagent_snapshot
                .as_ref()
                .is_some_and(|s| s.entries.is_empty() && !s.has_rich_log);

        match snapshot {
            Some(mut snap) => {
                if snap.seq > 0 {
                    let existing_authoritative_seq =
                        (!self.interaction.subagent_snapshot_is_provisional)
                            .then_some(self.interaction.inspected_subagent_snapshot.as_ref())
                            .flatten()
                            .filter(|s| s.thread_id == thread_id && s.subagent_id == subagent_id)
                            .map(|s| s.seq)
                            .unwrap_or(0);
                    if existing_authoritative_seq > snap.seq {
                        return;
                    }
                    let buffered = self
                        .interaction
                        .subagent_pending_deltas
                        .remove(&key)
                        .unwrap_or_default();
                    for (d_seq, d_entries, d_rich) in buffered {
                        if d_seq > snap.seq {
                            super::subagent_merge::merge_entries_into_snapshot(
                                &mut snap, d_seq, d_entries, false, d_rich,
                            );
                        }
                    }
                    let prev_seq = self
                        .interaction
                        .subagent_transcript_seqs
                        .get(&key)
                        .copied()
                        .unwrap_or(0);
                    self.interaction
                        .subagent_transcript_seqs
                        .insert(key, prev_seq.max(snap.seq));
                    if is_currently_inspected {
                        self.interaction.subagent_snapshot_is_provisional = false;
                        self.interaction.inspected_subagent_snapshot = Some(snap);
                        if self.interaction.subagent_inspector_scroll.auto_follow {
                            self.interaction.subagent_inspector_scroll.scroll_y =
                                self.interaction.subagent_inspector_scroll.max_scroll;
                        }
                    }
                    return;
                }
                let is_stale = if empty_provisional_only {
                    false
                } else {
                    match watermark {
                        Some((f_seq, f_gen)) => cur_gen > f_gen || cur_seq > f_seq,
                        None => cur_gen > 0,
                    }
                };
                if is_stale {
                    return;
                }
                self.interaction.subagent_pending_deltas.remove(&key);
                if is_currently_inspected {
                    self.interaction.subagent_snapshot_is_provisional = false;
                    self.interaction.inspected_subagent_snapshot = Some(snap);
                    if self.interaction.subagent_inspector_scroll.auto_follow {
                        self.interaction.subagent_inspector_scroll.scroll_y =
                            self.interaction.subagent_inspector_scroll.max_scroll;
                    }
                }
            }
            None => {
                let is_stale = match watermark {
                    Some((f_seq, f_gen)) => cur_gen > f_gen || cur_seq > f_seq,
                    None => cur_gen > 0,
                };
                if is_stale {
                    return;
                }
                self.interaction.subagent_pending_deltas.remove(&key);
                if is_currently_inspected {
                    let has_matching = self
                        .interaction
                        .inspected_subagent_snapshot
                        .as_ref()
                        .is_some_and(|s| s.thread_id == thread_id && s.subagent_id == subagent_id);
                    if !has_matching {
                        self.interaction.subagent_snapshot_is_provisional = false;
                        self.interaction.inspected_subagent_snapshot = None;
                    }
                }
            }
        }
    }

    pub fn scroll_subagent_inspector_up(&mut self, lines: usize) {
        self.interaction.subagent_inspector_scroll.scroll_up(lines);
    }

    pub fn scroll_subagent_inspector_down(&mut self, lines: usize) {
        self.interaction
            .subagent_inspector_scroll
            .scroll_down(lines);
    }

    pub fn scroll_subagent_inspector_to_top(&mut self) {
        self.interaction.subagent_inspector_scroll.scroll_to_top();
    }

    pub fn scroll_subagent_inspector_to_bottom(&mut self) {
        self.interaction
            .subagent_inspector_scroll
            .scroll_to_bottom();
    }

    pub fn exit_subagent_inspector(&mut self) {
        let Some((parent_id, _)) = self.interaction.inspected_subagent.clone() else {
            return;
        };
        self.clear_inspected_subagent();

        let cursor_on_subagent = self.thread_store.tree.selected_index().is_some_and(|idx| {
            matches!(
                self.thread_store.tree.nodes.get(idx),
                Some(TreeNode::Subagent { .. })
            )
        });
        if cursor_on_subagent {
            if let Some(parent_idx) = self
                .thread_store
                .tree
                .nodes
                .iter()
                .position(|n| matches!(n, TreeNode::Thread(t) if t.id == parent_id))
            {
                self.thread_store.tree.select_index(parent_idx);
            }
        }

        if self.split.is_split() {
            let stage_slot = self.split.stage_slot_id();
            if self.split.is_stage_focused() {
                let target_slot = self
                    .split
                    .pinned_slot_for_thread(&parent_id)
                    .or_else(|| {
                        self.split
                            .active_stage
                            .as_deref()
                            .filter(|&sid| sid == parent_id && !self.is_group_thread(sid))
                            .map(|_| stage_slot)
                    })
                    .or_else(|| {
                        self.split
                            .last_focused_pane
                            .filter(|&s| s != stage_slot && s.index() < self.split.pane_count())
                    })
                    .or_else(|| {
                        (0..self.split.pane_count())
                            .filter_map(SlotId::from_index)
                            .find(|&s| s != stage_slot)
                    });
                if let Some(slot) = target_slot {
                    if slot == stage_slot {
                        if let Some(stage_tid) = self.split.active_stage.clone() {
                            if self.interaction.focused_pane == FocusedPane::Tree {
                                let _ = self.split.focus_slot(slot);
                                if stage_tid != self.thread_store.active_thread_id
                                    && self.thread_store.threads.iter().any(|t| t.id == stage_tid)
                                {
                                    self.switch_thread_preserving_tree_selection(stage_tid);
                                }
                            } else {
                                let _ = self.request_activate_thread(&stage_tid, true);
                            }
                        }
                    } else if self.interaction.focused_pane == FocusedPane::Tree {
                        let _ = self.split.focus_slot(slot);
                        if let Some(tid) =
                            self.split.thread_at_slot(slot.index()).map(str::to_string)
                        {
                            if self.thread_store.threads.iter().any(|t| t.id == tid) {
                                self.switch_thread_preserving_tree_selection(tid);
                            }
                        }
                    } else {
                        let _ = self.focus_split_slot(slot);
                    }
                }
            }
        } else if matches!(
            self.interaction.focused_pane,
            FocusedPane::Transcript | FocusedPane::Composer | FocusedPane::Terminal
        ) {
            self.interaction.focused_pane = if self.active_is_group() {
                self.ui_prefs.sidebar_hidden = false;
                FocusedPane::Tree
            } else if self.active_is_terminal() {
                FocusedPane::Terminal
            } else {
                FocusedPane::Composer
            };
        }
        self.sync_focus_out();
    }

    pub(super) fn handle_key_subagent_inspector(&mut self, key: KeyEvent) -> bool {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);
        let no_ctrl_alt = !ctrl && !alt;

        if key.code == KeyCode::Esc && no_ctrl_alt {
            if self.interaction.pane_selection.is_some() {
                self.clear_pane_selection();
            } else {
                self.exit_subagent_inspector();
            }
            self.sync_focus_out();
            return true;
        }

        match (key.code, ctrl, alt, shift) {
            (KeyCode::PageUp, false, false, false) | (KeyCode::Char('u' | 'U'), true, false, _) => {
                let step = self.half_page_scroll_lines();
                self.scroll_subagent_inspector_up(step);
                self.sync_focus_out();
                return true;
            }
            (KeyCode::PageDown, false, false, false)
            | (KeyCode::Char('d' | 'D'), true, false, _) => {
                let step = self.half_page_scroll_lines();
                self.scroll_subagent_inspector_down(step);
                self.sync_focus_out();
                return true;
            }
            (KeyCode::Char('b' | 'B'), true, false, _) => {
                let step = self.full_page_scroll_lines();
                self.scroll_subagent_inspector_up(step);
                self.sync_focus_out();
                return true;
            }
            (KeyCode::Char('f' | 'F'), true, false, _) => {
                let step = self.full_page_scroll_lines();
                self.scroll_subagent_inspector_down(step);
                self.sync_focus_out();
                return true;
            }
            (KeyCode::Up | KeyCode::Char('k'), false, false, false) => {
                self.scroll_subagent_inspector_up(1);
                self.sync_focus_out();
                return true;
            }
            (KeyCode::Down | KeyCode::Char('j'), false, false, false) => {
                self.scroll_subagent_inspector_down(1);
                self.sync_focus_out();
                return true;
            }
            (KeyCode::Home | KeyCode::Char('g'), false, false, false) => {
                self.scroll_subagent_inspector_to_top();
                self.sync_focus_out();
                return true;
            }
            (KeyCode::End, false, false, false) | (KeyCode::Char('G'), false, false, _) => {
                self.scroll_subagent_inspector_to_bottom();
                self.sync_focus_out();
                return true;
            }
            _ => {}
        }

        self.set_persistent_notice(
            "Subagent inspector is read-only — press Esc to return to parent",
        );
        self.sync_focus_out();
        true
    }
}
