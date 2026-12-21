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
        crate::runner::rebuild_tree_nodes(self);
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
                    let existing_authoritative_seq = (!self.interaction.subagent_snapshot_is_provisional)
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
                            crate::runner::merge_entries_into_snapshot(
                                &mut snap,
                                d_seq,
                                d_entries,
                                false,
                                d_rich,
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
        self.interaction.subagent_inspector_scroll.scroll_down(lines);
    }

    pub fn scroll_subagent_inspector_to_top(&mut self) {
        self.interaction.subagent_inspector_scroll.scroll_to_top();
    }

    pub fn scroll_subagent_inspector_to_bottom(&mut self) {
        self.interaction.subagent_inspector_scroll.scroll_to_bottom();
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
            if let Some(parent_idx) = self.thread_store.tree.nodes.iter().position(|n| {
                matches!(n, TreeNode::Thread(t) if t.id == parent_id)
            }) {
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
                        if let Some(tid) = self.split.thread_at_slot(slot.index()).map(str::to_string) {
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
            (KeyCode::PageUp, false, false, false)
            | (KeyCode::Char('u' | 'U'), true, false, _) => {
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

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use crossterm::event::{
        KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
    };
    use grein_core::ThreadKind;
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;
    use super::*;
    use crate::engine_port::{
        HydratedSession, HydratedThread, SubagentStatus, SubagentTranscriptEntry,
        SubagentTranscriptEntryKind, ThreadMeta, TuiEngineEvent,
    };
    use crate::runner::{
        apply_engine_event, apply_hydrated_session, draw_frame_mut, rebuild_tree_nodes,
    };
    use crate::split::SplitPaneKind;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn ctrl(ch: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(ch), KeyModifiers::CONTROL)
    }

    fn ctrl_shift(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::CONTROL | KeyModifiers::SHIFT)
    }

    fn make_meta(id: &str, kind: ThreadKind) -> ThreadMeta {
        ThreadMeta {
            thread_id: id.to_string(),
            kind,
            ..ThreadMeta::default()
        }
    }

    fn make_sa(id: &str, role: &str, status: SubagentStatus) -> SubagentSnapshot {
        SubagentSnapshot {
            id: id.to_string(),
            role: role.to_string(),
            agent_type: "research".to_string(),
            model: Some("sonnet".to_string()),
            activity: Some("analyzing".to_string()),
            status,
            started_at_ms: 0,
            completed_at_ms: None,
        }
    }

    fn make_rich_snapshot(thread_id: &str, sa_id: &str, count: usize) -> SubagentTranscriptSnapshot {
        let entries = (0..count)
            .map(|i| SubagentTranscriptEntry {
                kind: SubagentTranscriptEntryKind::Message,
                title: format!("Entry {i}"),
                detail: None,
                timestamp_ms: Some(i as u64 * 10),
            })
            .collect();
        SubagentTranscriptSnapshot {
            thread_id: thread_id.to_string(),
            subagent_id: sa_id.to_string(),
            role: "Explorer".to_string(),
            agent_type: "research".to_string(),
            model: Some("sonnet".to_string()),
            status: SubagentStatus::Running,
            started_at_ms: 100,
            completed_at_ms: None,
            activity: Some("tailing".to_string()),
            has_rich_log: true, seq: 0,
            entries,
            truncated: false,
        }
    }

    fn build_app_with_threads(ids: &[&str]) -> App {
        let mut app = App::new();
        apply_hydrated_session(
            &mut app,
            &HydratedSession {
                active_thread_id: ids[0].to_string(),
                threads: ids
                    .iter()
                    .map(|id| HydratedThread {
                        id: (*id).to_string(),
                        title: (*id).to_string(),
                        ..HydratedThread::default()
                    })
                    .collect(),
            },
        );
        apply_engine_event(
            &mut app,
            TuiEngineEvent::ThreadMetadataUpdated {
                meta: ids
                    .iter()
                    .map(|id| make_meta(id, ThreadKind::Agent))
                    .collect(),
            },
        );
        rebuild_tree_nodes(&mut app);
        app
    }

    fn render_screen(app: &mut App, w: u16, h: u16) -> String {
        let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
        draw_frame_mut(&mut term, app).unwrap();
        let buf = term.backend().buffer();
        let mut out = String::new();
        for y in 0..buf.area.height {
            for x in 0..buf.area.width {
                out.push_str(buf[(x, y)].symbol());
            }
            out.push('\n');
        }
        out
    }

    #[test]
    fn guard2_sticky_bottom_auto_follow_pauses_on_up_and_resumes_on_end_g_or_bottom() {
        let mut app = build_app_with_threads(&["a1"]);
        app.thread_store
            .thread_subagents
            .insert("a1".to_string(), vec![make_sa("sa-1", "Explorer", SubagentStatus::Running)]);
        rebuild_tree_nodes(&mut app);

        app.inspect_subagent("a1", "sa-1");
        assert!(app.interaction.subagent_inspector_scroll.auto_follow);

        app.apply_subagent_transcript_loaded("a1", "sa-1", Some(make_rich_snapshot("a1", "sa-1", 30)));
        let _ = render_screen(&mut app, 100, 16);
        let initial_max = app.interaction.subagent_inspector_scroll.max_scroll;
        assert!(initial_max > 0);
        assert_eq!(app.interaction.subagent_inspector_scroll.scroll_y, initial_max);
        assert!(app.interaction.subagent_inspector_scroll.auto_follow);

        // Live update while auto_follow == true tails to the new bottom
        app.apply_subagent_transcript_loaded("a1", "sa-1", Some(make_rich_snapshot("a1", "sa-1", 40)));
        let _ = render_screen(&mut app, 100, 16);
        let next_max = app.interaction.subagent_inspector_scroll.max_scroll;
        assert!(next_max > initial_max);
        assert_eq!(app.interaction.subagent_inspector_scroll.scroll_y, next_max);

        // Scroll up via PageUp disables auto_follow and pauses scroll_y across updates
        app.handle_key_event(key(KeyCode::PageUp));
        assert!(!app.interaction.subagent_inspector_scroll.auto_follow);
        let paused_scroll = app.interaction.subagent_inspector_scroll.scroll_y;
        assert!(paused_scroll < next_max);

        app.apply_subagent_transcript_loaded("a1", "sa-1", Some(make_rich_snapshot("a1", "sa-1", 55)));
        let _ = render_screen(&mut app, 100, 16);
        assert!(!app.interaction.subagent_inspector_scroll.auto_follow);
        assert_eq!(app.interaction.subagent_inspector_scroll.scroll_y, paused_scroll);

        // Pressing End re-enables auto_follow and jumps to bottom
        app.handle_key_event(key(KeyCode::End));
        assert!(app.interaction.subagent_inspector_scroll.auto_follow);
        assert_eq!(
            app.interaction.subagent_inspector_scroll.scroll_y,
            app.interaction.subagent_inspector_scroll.max_scroll
        );

        // Scrolling up with Ctrl+U pauses, pressing 'G' resumes
        app.handle_key_event(ctrl('u'));
        assert!(!app.interaction.subagent_inspector_scroll.auto_follow);
        app.handle_key_event(key(KeyCode::Char('G')));
        assert!(app.interaction.subagent_inspector_scroll.auto_follow);

        // Mouse wheel up over right pane disables auto_follow; scrolling down to bottom resumes
        let right_inner = app.interaction.pane_rects.right_inner.unwrap();
        app.handle_mouse_event(MouseEvent {
            kind: MouseEventKind::ScrollUp,
            column: right_inner.x + 1,
            row: right_inner.y + 1,
            modifiers: KeyModifiers::NONE,
        });
        assert!(!app.interaction.subagent_inspector_scroll.auto_follow);

        for _ in 0..10 {
            app.handle_mouse_event(MouseEvent {
                kind: MouseEventKind::ScrollDown,
                column: right_inner.x + 1,
                row: right_inner.y + 1,
                modifiers: KeyModifiers::NONE,
            });
        }
        assert!(app.interaction.subagent_inspector_scroll.auto_follow);
    }

    #[test]
    fn single_pane_suppresses_composer_ignores_write_keys_and_esc_exits_to_parent() {
        let mut app = build_app_with_threads(&["a1"]);
        app.thread_store
            .thread_subagents
            .insert("a1".to_string(), vec![make_sa("sa-1", "Explorer", SubagentStatus::Running)]);
        rebuild_tree_nodes(&mut app);

        app.inspect_subagent("a1", "sa-1");
        app.apply_subagent_transcript_loaded("a1", "sa-1", Some(make_rich_snapshot("a1", "sa-1", 5)));
        app.pending_actions.clear();

        let screen = render_screen(&mut app, 110, 24);
        assert!(screen.contains("READ-ONLY"), "{screen}");
        assert!(screen.contains("INSPECT · SUBAGENT"), "{screen}");
        assert!(app.interaction.pane_rects.composer_inner.is_none());

        // Write keys and paste do not mutate composer or emit SendPrompt
        app.handle_key_event(key(KeyCode::Char('x')));
        assert!(app.composer.input_buffer.is_empty());
        assert!(app
            .interaction
            .status_notice
            .as_deref()
            .is_some_and(|n| n.contains("read-only")));
        app.handle_key_event(key(KeyCode::Enter));
        assert!(app.pending_actions.is_empty());
        assert!(app.handle_paste_event("hello"));
        assert!(app.composer.input_buffer.is_empty());

        // Esc exits cleanly back to parent agent & Composer
        app.handle_key_event(key(KeyCode::Esc));
        assert_eq!(app.interaction.inspected_subagent, None);
        assert_eq!(app.interaction.focused_pane, FocusedPane::Composer);
        let after = render_screen(&mut app, 110, 24);
        assert!(app.interaction.pane_rects.composer_inner.is_some());
        assert!(!after.contains("INSPECT · SUBAGENT"), "{after}");
    }

    #[test]
    fn split_three_pin_stage_automounts_on_subagent_inspect_and_demounts_on_pinned_refocus() {
        let mut app = build_app_with_threads(&["a1", "a2", "a3"]);
        app.thread_store
            .thread_subagents
            .insert("a1".to_string(), vec![make_sa("sa-1", "PinOneWorker", SubagentStatus::Running)]);
        rebuild_tree_nodes(&mut app);

        app.execute_sidebar_command(":pin a1 1");
        app.execute_sidebar_command(":pin a2 2");
        app.execute_sidebar_command(":pin a3 3");
        assert_eq!(app.split.pinned.len(), 3);
        assert!(app.split.is_four_grid_stage_demounted(app.is_stage_preview_active()));
        let _ = render_screen(&mut app, 140, 32);
        assert_eq!(app.split.rendered_panes.len(), 3);

        // Select subagent under pinned a1 in Tree and press Enter -> Stage mounts in 2x2!
        app.set_focus(FocusedPane::Tree);
        let sa_idx = app
            .thread_store
            .tree
            .nodes
            .iter()
            .position(|n| matches!(n, TreeNode::Subagent { subagent_id, .. } if subagent_id == "sa-1"))
            .unwrap();
        app.thread_store.tree.select_index(sa_idx);
        app.handle_key_event(key(KeyCode::Enter));
        assert_eq!(
            app.interaction.inspected_subagent,
            Some(("a1".to_string(), "sa-1".to_string()))
        );
        assert!(app.is_stage_preview_active());
        assert!(!app.split.is_four_grid_stage_demounted(app.is_stage_preview_active()));

        let screen = render_screen(&mut app, 140, 32);
        assert_eq!(app.split.rendered_panes.len(), 4);
        assert_eq!(app.split.pinned.len(), 3);
        let stage_hit = app
            .split
            .rendered_panes
            .iter()
            .find(|h| h.kind == SplitPaneKind::SubagentInspector)
            .expect("Stage must render SubagentInspector");
        assert!(!stage_hit.is_pinned);
        assert!(screen.contains("Stage · ◈ PinOneWorker"), "{screen}");
        assert!(screen.contains("READ-ONLY"), "{screen}");

        // Refocus via click on Pin #1 -> clears inspected_subagent & Stage demounts!
        let pin1_hit = app
            .split
            .rendered_panes
            .iter()
            .find(|h| h.thread_id.as_deref() == Some("a1"))
            .unwrap()
            .clone();
        let inner = pin1_hit.content_inner.unwrap();
        app.handle_mouse_event(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: inner.x + 1,
            row: inner.y + 1,
            modifiers: KeyModifiers::NONE,
        });
        app.handle_mouse_event(MouseEvent {
            kind: MouseEventKind::Up(MouseButton::Left),
            column: inner.x + 1,
            row: inner.y + 1,
            modifiers: KeyModifiers::NONE,
        });
        assert_eq!(app.interaction.inspected_subagent, None);
        let _ = render_screen(&mut app, 140, 32);
        assert_eq!(app.split.rendered_panes.len(), 3);

        // Re-inspect, then refocus via 'w' -> demounts Stage
        app.set_focus(FocusedPane::Tree);
        app.inspect_subagent("a1", "sa-1");
        let _ = render_screen(&mut app, 140, 32);
        assert_eq!(app.split.rendered_panes.len(), 4);
        app.handle_key_event(key(KeyCode::Char('w')));
        assert_eq!(app.interaction.inspected_subagent, None);
        let _ = render_screen(&mut app, 140, 32);
        assert_eq!(app.split.rendered_panes.len(), 3);

        // Re-inspect, then refocus via Ctrl+Shift+Right -> demounts Stage
        app.set_focus(FocusedPane::Tree);
        app.inspect_subagent("a1", "sa-1");
        let _ = render_screen(&mut app, 140, 32);
        assert_eq!(app.split.rendered_panes.len(), 4);
        app.handle_key_event(ctrl_shift(KeyCode::Right));
        assert_eq!(app.interaction.inspected_subagent, None);
        let _ = render_screen(&mut app, 140, 32);
        assert_eq!(app.split.rendered_panes.len(), 3);

        // Re-inspect, then press Esc -> demounts Stage
        app.set_focus(FocusedPane::Tree);
        app.inspect_subagent("a1", "sa-1");
        let _ = render_screen(&mut app, 140, 32);
        assert_eq!(app.split.rendered_panes.len(), 4);
        app.handle_key_event(key(KeyCode::Esc));
        assert_eq!(app.interaction.inspected_subagent, None);
        let _ = render_screen(&mut app, 140, 32);
        assert_eq!(app.split.rendered_panes.len(), 3);

        // Re-inspect, then select pinned thread via 'k' in tree -> demounts Stage
        app.set_focus(FocusedPane::Tree);
        app.inspect_subagent("a1", "sa-1");
        let _ = render_screen(&mut app, 140, 32);
        assert_eq!(app.split.rendered_panes.len(), 4);
        app.handle_key_event(key(KeyCode::Char('k')));
        assert_eq!(app.interaction.inspected_subagent, None);
        let _ = render_screen(&mut app, 140, 32);
        assert_eq!(app.split.rendered_panes.len(), 3);
    }

    #[test]
    fn hydration_lists_subagents_and_subagent_updated_refreshes_inspected_without_spam() {
        let mut app = build_app_with_threads(&["a1", "a2"]);
        let mut listed = HashMap::new();
        listed.insert(
            "a1".to_string(),
            vec![make_sa("sa-1", "Explorer", SubagentStatus::Running)],
        );
        listed.insert(
            "a2".to_string(),
            vec![make_sa("sa-2", "Other", SubagentStatus::Running)],
        );

        app.apply_subagents_listed(listed);
        assert!(app.thread_store.tree.nodes.iter().any(|n| matches!(
            n,
            TreeNode::Subagent { subagent_id, .. } if subagent_id == "sa-1"
        )));

        // Inspecting sa-1 queues exactly 1 FetchSubagentTranscript; repeated inspect does not spam
        app.pending_actions.clear();
        app.inspect_subagent("a1", "sa-1");
        app.inspect_subagent("a1", "sa-1");
        let fetch_count = app
            .pending_actions
            .iter()
            .filter(|a| matches!(a, AppAction::FetchSubagentTranscript { .. }))
            .count();
        assert_eq!(fetch_count, 1);

        // SubagentUpdated for unrelated sa-2 does NOT queue FetchSubagentTranscript
        app.pending_actions.clear();
        apply_engine_event(
            &mut app,
            TuiEngineEvent::SubagentUpdated {
                thread_id: "a2".to_string(),
                subagent: make_sa("sa-2", "Other", SubagentStatus::Completed),
            },
        );
        assert!(app.pending_actions.is_empty());

        // SubagentUpdated for currently inspected sa-1 DOES re-queue FetchSubagentTranscript (deduplicated)
        apply_engine_event(
            &mut app,
            TuiEngineEvent::SubagentUpdated {
                thread_id: "a1".to_string(),
                subagent: make_sa("sa-1", "Explorer", SubagentStatus::Running),
            },
        );
        apply_engine_event(
            &mut app,
            TuiEngineEvent::SubagentUpdated {
                thread_id: "a1".to_string(),
                subagent: make_sa("sa-1", "Explorer", SubagentStatus::Completed),
            },
        );
        let refresh_count = app
            .pending_actions
            .iter()
            .filter(|a| matches!(
                a,
                AppAction::FetchSubagentTranscript { thread_id, subagent_id }
                    if thread_id == "a1" && subagent_id == "sa-1"
            ))
            .count();
        assert_eq!(refresh_count, 1);
    }

    #[test]
    fn dismiss_terminal_subagent_local_clears_expanded_group_when_only_running_remains() {
        let mut app = build_app_with_threads(&["a1"]);
        app.thread_store.thread_subagents.insert(
            "a1".to_string(),
            vec![
                make_sa("sa-run", "Runner", SubagentStatus::Running),
                make_sa("sa-done", "Done", SubagentStatus::Completed),
            ],
        );
        app.interaction.expanded_subagent_groups.insert("a1".to_string());
        assert!(app.dismiss_terminal_subagent_local("a1", "sa-done"));
        assert!(!app.interaction.expanded_subagent_groups.contains("a1"));
        assert_eq!(app.thread_store.thread_subagents.get("a1").map(Vec::len), Some(1));
    }

    #[test]
    fn dismiss_inspected_terminal_subagent_in_tree_split_mode_preserves_tree_cursor() {
        let mut app = build_app_with_threads(&["a1", "a2", "a3"]);
        app.execute_sidebar_command(":pin a1 1");
        app.thread_store
            .thread_subagents
            .insert("a3".to_string(), vec![make_sa("sa-done", "Worker", SubagentStatus::Completed)]);
        rebuild_tree_nodes(&mut app);
        app.toggle_subagent_group_expand("a3");
        let sa_idx = app
            .thread_store
            .tree
            .nodes
            .iter()
            .position(|n| matches!(n, TreeNode::Subagent { subagent_id, .. } if subagent_id == "sa-done"))
            .unwrap();
        app.thread_store.tree.select_index(sa_idx);
        app.inspect_subagent("a3", "sa-done");
        app.split.focus_slot(app.split.stage_slot_id());
        app.set_focus(FocusedPane::Tree);

        app.handle_key_event(key(KeyCode::Char('d')));

        assert_eq!(app.interaction.inspected_subagent, None);
        assert_eq!(app.interaction.focused_pane, FocusedPane::Tree);
        assert_eq!(app.selected_tree_thread_id_str(), Some("a3"));
        assert!(matches!(
            app.pending_actions.back(),
            Some(AppAction::DismissSubagent { thread_id, subagent_id })
                if thread_id == "a3" && subagent_id == "sa-done"
        ));
    }
}

