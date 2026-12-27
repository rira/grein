use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use super::paste::{parse_local_image_path_candidate, try_attach_image_from_pasted_path};
use super::transcript_ops::TranscriptScroll;
use super::types::{ActiveModal, App, AppAction, FocusedPane, SidebarView};

pub(super) use crate::search::clamp_char_boundary;

pub(crate) fn is_altgr_char(c: char, ctrl: bool, alt: bool) -> bool {
    (!ctrl && !alt)
        || (ctrl && alt && !c.is_ascii_control())
        || (!ctrl && alt && !c.is_ascii_control() && !c.is_ascii_alphanumeric() && c != ' ')
}

pub(crate) fn is_paste_key(key: KeyEvent) -> bool {
    if !matches!(key.code, KeyCode::Char('v' | 'V')) {
        return false;
    }
    let mods = key.modifiers;
    if mods.intersects(KeyModifiers::HYPER | KeyModifiers::META) {
        return false;
    }
    let has_ctrl = mods.contains(KeyModifiers::CONTROL);
    let has_alt = mods.contains(KeyModifiers::ALT);
    let has_super = mods.contains(KeyModifiers::SUPER);
    matches!(
        (has_ctrl, has_alt, has_super),
        (true, false, false) | (false, true, false) | (false, false, true)
    )
}

fn is_word_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
}

fn sanitize_color_paste(text: &str) -> String {
    text.split(['\r', '\n'])
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("")
        .chars()
        .filter(|c| !c.is_control())
        .collect()
}

pub fn line_start(buf: &str, pos: usize) -> usize {
    let pos = clamp_char_boundary(buf, pos);
    match buf[..pos].rfind('\n') {
        Some(nl) => nl + 1,
        None => 0,
    }
}

pub fn line_end(buf: &str, pos: usize) -> usize {
    let pos = clamp_char_boundary(buf, pos);
    match buf[pos..].find('\n') {
        Some(rel) => pos + rel,
        None => buf.len(),
    }
}

pub fn prev_word_boundary(buf: &str, pos: usize) -> usize {
    let mut idx = clamp_char_boundary(buf, pos);
    let mut iter = buf[..idx].char_indices().rev().peekable();
    while let Some(&(byte_idx, ch)) = iter.peek() {
        if is_word_char(ch) {
            break;
        }
        idx = byte_idx;
        iter.next();
    }
    while let Some(&(byte_idx, ch)) = iter.peek() {
        if !is_word_char(ch) {
            break;
        }
        idx = byte_idx;
        iter.next();
    }
    idx
}

pub fn next_word_boundary(buf: &str, pos: usize) -> usize {
    let mut idx = clamp_char_boundary(buf, pos);
    for ch in buf[idx..].chars() {
        if is_word_char(ch) {
            break;
        }
        idx += ch.len_utf8();
    }
    for ch in buf[idx..].chars() {
        if !is_word_char(ch) {
            break;
        }
        idx += ch.len_utf8();
    }
    idx
}

impl App {
    pub fn handle_paste_event(&mut self, text: &str) -> bool {
        self.sync_focus_in();
        if let Some(modal) = self.top_modal() {
            let handled = match modal {
                ActiveModal::Settings => {
                    let mut cursor = self.interaction.settings_color_cursor;
                    let mut updated = false;
                    if let Some(picker) = self.modals.settings_mut() {
                        if picker.active_tab == crate::theme::SettingsModalTab::Colors {
                            if let Some(ref mut buf) = picker.color_input {
                                let clean = sanitize_color_paste(text);
                                if clean.is_empty() {
                                    return false;
                                }
                                crate::ui::insert_single_line_into(buf, &mut cursor, &clean);
                                picker.color_error = None;
                                updated = true;
                            }
                        }
                    }
                    if updated {
                        self.interaction.settings_color_cursor = cursor;
                    }
                    updated
                }
                ActiveModal::Palette => {
                    if let Some(p) = self.modals.palette_mut() {
                        if p.input.insert_single_line(text) {
                            p.match_idx = 0;
                        }
                        true
                    } else {
                        false
                    }
                }
                ActiveModal::SessionPicker => self.paste_into_session_picker(text),
                ActiveModal::QuickSwitcher => self.paste_into_quick_switcher(text),
                ActiveModal::Help => {
                    if let Some(help) = self.modals.help_mut() {
                        if help.filter_active {
                            if help.filter_input.insert_single_line(text) {
                                help.scroll_offset = 0;
                            }
                            true
                        } else {
                            false
                        }
                    } else {
                        false
                    }
                }
                ActiveModal::SideQuestion => {
                    if let Some(sq) = self.modals.side_question_mut() {
                        sq.input.insert_single_line(text)
                    } else {
                        false
                    }
                }
                ActiveModal::RaceLaunch => {
                    if let Some(modal) = self.modals.race_launch_mut() {
                        modal.focus_row = modal.slots.len();
                        crate::ui::insert_single_line_into(
                            &mut modal.prompt,
                            &mut modal.cursor,
                            text,
                        )
                    } else {
                        false
                    }
                }
                ActiveModal::Permission
                | ActiveModal::ProfileEnterConfirm
                | ActiveModal::WorktreeDelete
                | ActiveModal::ThreadDelete
                | ActiveModal::ActionConfirm
                | ActiveModal::QuitConfirm
                | ActiveModal::AgentPicker
                | ActiveModal::ProfilePicker
                | ActiveModal::ConfigPicker
                | ActiveModal::PinSlotPicker => false,
            };
            if handled {
                self.sync_focus_out();
            }
            return handled;
        }
        if self.is_focused_control_tower_active()
            && matches!(
                self.interaction.focused_pane,
                FocusedPane::Terminal | FocusedPane::Composer | FocusedPane::Transcript
            )
        {
            self.set_persistent_notice("Control Tower is read-only — press Esc to return");
            self.sync_focus_out();
            return true;
        }
        if self.is_focused_race_scorecard_active()
            && matches!(
                self.interaction.focused_pane,
                FocusedPane::Terminal | FocusedPane::Composer | FocusedPane::Transcript
            )
        {
            self.set_persistent_notice("Race Scorecard is read-only — press Esc to return");
            self.sync_focus_out();
            return true;
        }
        if self.is_focused_snapshots_active()
            && matches!(
                self.interaction.focused_pane,
                FocusedPane::Terminal | FocusedPane::Composer | FocusedPane::Transcript
            )
        {
            self.set_persistent_notice("Snapshots timeline is read-only — press Esc to return");
            self.sync_focus_out();
            return true;
        }
        if self.is_focused_trace_inspector_active()
            && matches!(
                self.interaction.focused_pane,
                FocusedPane::Terminal | FocusedPane::Composer | FocusedPane::Transcript
            )
        {
            self.set_persistent_notice("Trace inspector is read-only — press Esc to return");
            self.sync_focus_out();
            return true;
        }
        if self.is_focused_subagent_inspector_active()
            && matches!(
                self.interaction.focused_pane,
                FocusedPane::Terminal | FocusedPane::Composer | FocusedPane::Transcript
            )
        {
            self.set_persistent_notice(
                "Subagent inspector is read-only — press Esc to return to parent",
            );
            self.sync_focus_out();
            return true;
        }
        if self.interaction.focused_pane == FocusedPane::Terminal && !self.active_is_group() {
            if text.is_empty() || self.is_terminal_exited(&self.thread_store.active_thread_id) {
                return false;
            }
            let bracketed = self
                .thread_store
                .pty_screens
                .get(&self.thread_store.active_thread_id)
                .is_some_and(|s| s.bracketed_paste);
            let bytes = crate::vt_input::encode_paste(text, bracketed);
            if !bytes.is_empty() {
                self.pending_actions.push_back(AppAction::PtyWrite {
                    thread_id: self.thread_store.active_thread_id.clone(),
                    bytes,
                });
            }
            self.sync_focus_out();
            return true;
        }
        if self.interaction.focused_pane == FocusedPane::Tree {
            if let Some(ref mut prompt) = self.interaction.rename_prompt {
                let _ = crate::ui::insert_single_line_into(
                    &mut prompt.buffer,
                    &mut prompt.cursor,
                    text,
                );
                self.sync_focus_out();
                return true;
            }
            if self.worktree_panel.sidebar_view == SidebarView::Worktrees
                && self.worktree_panel.worktree_filter_active
            {
                let _ = crate::ui::insert_single_line_into(
                    &mut self.worktree_panel.worktree_filter_query,
                    &mut self.worktree_panel.worktree_filter_cursor,
                    text,
                );
                self.clamp_worktree_selection();
                self.maybe_fetch_selected_worktree_diff(false);
                self.sync_focus_out();
                return true;
            }
            if self.interaction.transcript_search.editing {
                let _ = crate::ui::insert_single_line_into(
                    &mut self.interaction.transcript_search.query,
                    &mut self.interaction.transcript_search.cursor,
                    text,
                );
                self.recompute_transcript_search_and_scroll();
                self.sync_focus_out();
                return true;
            }
            return false;
        }
        if self.interaction.transcript_search.editing {
            let _ = crate::ui::insert_single_line_into(
                &mut self.interaction.transcript_search.query,
                &mut self.interaction.transcript_search.cursor,
                text,
            );
            self.recompute_transcript_search_and_scroll();
            self.sync_focus_out();
            return true;
        }
        if self.interaction.focused_pane == FocusedPane::Composer && !self.active_is_group() {
            if text.is_empty() {
                if self.can_attach_image_in_composer() {
                    if self.ui_prefs.async_clipboard {
                        self.queue_async_clipboard_paste(true, false);
                        return true;
                    }
                    return match self.try_paste_clipboard_image() {
                        Some(Ok(())) => true,
                        Some(Err(err)) => {
                            self.interaction.status_notice = Some(format!("Paste failed: {err}"));
                            false
                        }
                        None => {
                            self.interaction.status_notice = Some("Clipboard is empty".to_string());
                            false
                        }
                    };
                }
                if self.composer.editing_queued.is_some() {
                    self.interaction.status_notice =
                        Some("Finish or cancel queued edit before attaching images".to_string());
                }
                return false;
            }
            if self.can_attach_image_in_composer() {
                if self.ui_prefs.async_clipboard {
                    if let Some(path) = parse_local_image_path_candidate(text) {
                        self.queue_async_read_image_path(path, text.to_string());
                        return true;
                    }
                } else {
                    match try_attach_image_from_pasted_path(text) {
                        Ok(Some(att)) => {
                            self.push_attached_image(att);
                            return true;
                        }
                        Err(err) => {
                            self.interaction.status_notice = Some(format!("Paste failed: {err}"));
                            return false;
                        }
                        Ok(None) => {}
                    }
                }
            }
            return self.insert_pasted_text_without_image_probe(text);
        }
        false
    }

    pub(super) fn insert_pasted_text_without_image_probe(&mut self, text: &str) -> bool {
        if text.is_empty() {
            return false;
        }
        let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
        let pos = clamp_char_boundary(&self.composer.input_buffer, self.composer.cursor_position);
        self.composer.input_buffer.insert_str(pos, &normalized);
        self.composer.cursor_position = pos + normalized.len();
        self.interaction.status_notice = None;
        self.composer.composer_history.reset_navigation();
        self.composer.composer_desired_col = None;
        self.composer.composer_completion_dismissed = false;
        self.composer.slash_popup_dismissed = false;
        self.composer.slash_popup_idx = 0;
        self.sync_worktree_autocomplete(true);
        self.sync_composer_completion();
        self.sync_focus_out();
        true
    }

    pub fn composer_input(&self) -> &str {
        &self.composer.input_buffer
    }

    pub fn composer_content(&self) -> &str {
        &self.composer.input_buffer
    }

    pub fn composer_line_count(&self) -> u16 {
        self.composer.input_buffer.split('\n').count().max(1) as u16
    }

    pub fn composer_cursor_2d(&self) -> (u16, u16) {
        let clamped_pos =
            clamp_char_boundary(&self.composer.input_buffer, self.composer.cursor_position);
        let prefix = &self.composer.input_buffer[..clamped_pos];
        let row = prefix.bytes().filter(|&b| b == b'\n').count() as u16;
        let col = match prefix.rfind('\n') {
            Some(idx) => prefix[idx + 1..].chars().count() as u16,
            None => prefix.chars().count() as u16,
        };
        (col, row)
    }

    pub fn last_submitted_prompt(&self) -> Option<String> {
        self.composer.last_submitted_prompt.clone()
    }

    fn kill_range(&mut self, start: usize, end: usize) {
        let start = clamp_char_boundary(&self.composer.input_buffer, start);
        let end = clamp_char_boundary(&self.composer.input_buffer, end);
        if end > start {
            self.composer.kill_ring = self.composer.input_buffer.drain(start..end).collect();
        }
        self.composer.cursor_position = start;
    }

    fn move_composer_cursor_vertical(&mut self, delta: isize) -> bool {
        let max_width = (self.composer.last_composer_inner_width > 0)
            .then_some(self.composer.last_composer_inner_width as usize);
        let layout = crate::render::layout_composer_visual_rows(
            &self.composer.input_buffer,
            self.composer.cursor_position,
            max_width,
        );
        if layout.rows.is_empty() {
            return false;
        }
        let curr_row = layout.cursor_row as usize;
        let target_row_isize = curr_row as isize + delta;
        if target_row_isize < 0 || (target_row_isize as usize) >= layout.rows.len() {
            return false;
        }
        let desired_col = *self
            .composer
            .composer_desired_col
            .get_or_insert(layout.cursor_col as usize);
        let target_row = &layout.rows[target_row_isize as usize];
        let best_byte = target_row
            .stops
            .iter()
            .copied()
            .min_by_key(|&(_, col)| (col.abs_diff(desired_col), usize::from(col > desired_col)))
            .map(|(byte, _)| byte)
            .unwrap_or(self.composer.cursor_position);
        self.composer.cursor_position = clamp_char_boundary(&self.composer.input_buffer, best_byte);
        true
    }

    pub fn begin_edit_queued_prompt(&mut self, thread_id: &str, queue_id: &str) -> bool {
        if thread_id != self.thread_store.active_thread_id {
            return false;
        }
        let already_editing_thread = self
            .composer
            .editing_queued
            .as_ref()
            .is_some_and(|e| e.thread_id == thread_id);
        if !already_editing_thread && self.has_composer_draft_for(thread_id) {
            self.set_persistent_notice(
                "Clear or send current draft before editing a queued prompt",
            );
            return false;
        }
        let Some((content, attachment_count)) = self
            .thread_store
            .thread_queued_turns
            .get(thread_id)
            .and_then(|items| items.iter().find(|i| i.queue_id == queue_id))
            .map(|item| (item.content.clone(), item.attachment_count))
        else {
            return false;
        };
        self.composer.input_buffer = content;
        self.composer.cursor_position = self.composer.input_buffer.len();
        self.composer.composer_scroll_y = 0;
        self.composer.composer_desired_col = None;
        self.composer.composer_history.reset_navigation();
        self.composer.composer_completion = None;
        self.composer.composer_completion_dismissed = true;
        self.composer.slash_popup_dismissed = false;
        self.composer.slash_popup_idx = 0;
        self.worktree_panel.worktree_autocomplete_open = false;
        self.worktree_panel.worktree_autocomplete_idx = 0;
        self.composer.editing_queued = Some(super::composer_state::EditingQueuedTurn {
            thread_id: thread_id.to_string(),
            queue_id: queue_id.to_string(),
            attachment_count,
        });
        self.sync_worktree_autocomplete(true);
        if !self.active_is_terminal() && !self.active_is_group() {
            self.set_focus(FocusedPane::Composer);
        }
        self.clear_status_notice();
        true
    }

    pub(crate) fn restore_stashed_thread_draft(&mut self, thread_id: &str) {
        if thread_id != self.thread_store.active_thread_id {
            return;
        }
        if let Some(stashed) = self
            .thread_store
            .thread_drafts
            .remove(thread_id)
            .filter(|d| !d.is_empty())
        {
            self.composer.input_buffer = if self.composer.input_buffer.is_empty() {
                stashed
            } else {
                format!("{stashed}\n\n{}", self.composer.input_buffer)
            };
            self.composer.cursor_position = self.composer.input_buffer.len();
        }
        if let Some(atts) = self
            .thread_store
            .thread_pending_attachments
            .remove(thread_id)
            .filter(|a| !a.is_empty())
        {
            self.composer.pending_attachments.extend(atts);
        }
    }

    pub fn begin_edit_latest_queued_prompt_for_active(&mut self) -> bool {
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
        self.begin_edit_queued_prompt(&active_id, &queue_id)
    }

    pub(super) fn handle_key_composer(&mut self, key: KeyEvent) -> bool {
        let prev_buf = self.composer.input_buffer.clone();
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);
        let is_vertical =
            matches!(key.code, KeyCode::Up | KeyCode::Down) && !ctrl && !alt && !shift;
        let pos = clamp_char_boundary(&self.composer.input_buffer, self.composer.cursor_position);
        let mut history_recalled = false;

        let handled = match (key.code, ctrl, alt) {
            (KeyCode::Enter, _, _) => {
                if key
                    .modifiers
                    .intersects(KeyModifiers::SHIFT | KeyModifiers::CONTROL | KeyModifiers::ALT)
                {
                    self.composer.input_buffer.insert(pos, '\n');
                    self.composer.cursor_position = pos + 1;
                } else {
                    let prompt = std::mem::take(&mut self.composer.input_buffer);
                    self.composer.cursor_position = 0;
                    self.submit_composer_prompt(prompt);
                }
                true
            }
            (KeyCode::Char('j' | 'J'), true, false) => {
                self.composer.input_buffer.insert(pos, '\n');
                self.composer.cursor_position = pos + 1;
                true
            }
            (KeyCode::Char('a' | 'A'), true, false) | (KeyCode::Home, false, false) => {
                self.composer.cursor_position = line_start(&self.composer.input_buffer, pos);
                true
            }
            (KeyCode::Char('e' | 'E'), true, false) | (KeyCode::End, false, false) => {
                self.composer.cursor_position = line_end(&self.composer.input_buffer, pos);
                true
            }
            (KeyCode::Char('b' | 'B'), true, false) => {
                if let Some((idx, _)) = self.composer.input_buffer[..pos].char_indices().next_back()
                {
                    self.composer.cursor_position = idx;
                } else {
                    self.composer.cursor_position = 0;
                }
                true
            }
            (KeyCode::Char('f' | 'F'), true, false) => {
                if let Some(ch) = self.composer.input_buffer[pos..].chars().next() {
                    self.composer.cursor_position = pos + ch.len_utf8();
                } else {
                    self.composer.cursor_position = self.composer.input_buffer.len();
                }
                true
            }
            (KeyCode::Char('d' | 'D'), true, false) => {
                self.composer.cursor_position = pos;
                if pos < self.composer.input_buffer.len() {
                    self.composer.input_buffer.remove(pos);
                }
                true
            }
            (KeyCode::Char('k' | 'K'), true, false) => {
                let end = line_end(&self.composer.input_buffer, pos);
                let kill_end = if pos < end {
                    end
                } else if pos < self.composer.input_buffer.len() {
                    pos + 1
                } else {
                    pos
                };
                self.kill_range(pos, kill_end);
                true
            }
            (KeyCode::Char('u' | 'U'), true, false) => {
                if self.composer.input_buffer.is_empty()
                    && !self.composer.pending_attachments.is_empty()
                {
                    self.composer.pending_attachments.clear();
                    self.interaction.status_notice = Some("Cleared attachments".to_string());
                    self.promote_eligible_deferred_permissions();
                } else {
                    let start = line_start(&self.composer.input_buffer, pos);
                    let kill_start = if pos > start {
                        start
                    } else if pos > 0 {
                        pos - 1
                    } else {
                        pos
                    };
                    self.kill_range(kill_start, pos);
                }
                true
            }
            (KeyCode::Char('w' | 'W'), true, false) | (KeyCode::Backspace, false, true) => {
                let start = prev_word_boundary(&self.composer.input_buffer, pos);
                self.kill_range(start, pos);
                true
            }
            (KeyCode::Char('d' | 'D'), false, true)
            | (KeyCode::Delete, true, false)
            | (KeyCode::Delete, false, true) => {
                let end = next_word_boundary(&self.composer.input_buffer, pos);
                self.kill_range(pos, end);
                true
            }
            (KeyCode::Left, true, false)
            | (KeyCode::Left, false, true)
            | (KeyCode::Char('b' | 'B'), false, true)
                if !shift || matches!(key.code, KeyCode::Char(_)) =>
            {
                self.composer.cursor_position =
                    prev_word_boundary(&self.composer.input_buffer, pos);
                true
            }
            (KeyCode::Right, true, false)
            | (KeyCode::Right, false, true)
            | (KeyCode::Char('f' | 'F'), false, true)
                if !shift || matches!(key.code, KeyCode::Char(_)) =>
            {
                self.composer.cursor_position =
                    next_word_boundary(&self.composer.input_buffer, pos);
                true
            }
            (KeyCode::Char('y' | 'Y'), true, false) => {
                if !self.composer.kill_ring.is_empty() {
                    self.composer
                        .input_buffer
                        .insert_str(pos, &self.composer.kill_ring);
                    self.composer.cursor_position = pos + self.composer.kill_ring.len();
                } else {
                    self.composer.cursor_position = pos;
                }
                true
            }
            _ if is_paste_key(key) => {
                self.paste_from_clipboard();
                true
            }
            (KeyCode::Char(c), _, _) if is_altgr_char(c, ctrl, alt) => {
                self.composer.input_buffer.insert(pos, c);
                self.composer.cursor_position = pos + c.len_utf8();
                true
            }
            (KeyCode::Backspace, false, false)
                if pos == 0
                    && self.composer.input_buffer.is_empty()
                    && !self.composer.pending_attachments.is_empty() =>
            {
                self.composer.pending_attachments.pop();
                let remaining = self.composer.pending_attachments.len();
                self.interaction.status_notice = Some(if remaining == 0 {
                    "Removed attachment".to_string()
                } else {
                    format!("Removed attachment ({remaining} remaining)")
                });
                true
            }
            (KeyCode::Backspace, false, false) if pos > 0 => {
                if let Some((idx, _)) = self.composer.input_buffer[..pos].char_indices().next_back()
                {
                    self.composer.input_buffer.remove(idx);
                    self.composer.cursor_position = idx;
                    true
                } else {
                    false
                }
            }
            (KeyCode::Delete, false, false) if pos < self.composer.input_buffer.len() => {
                self.composer.input_buffer.remove(pos);
                self.composer.cursor_position = pos;
                true
            }
            (KeyCode::Left, false, false) if !shift && pos > 0 => {
                if let Some((idx, _)) = self.composer.input_buffer[..pos].char_indices().next_back()
                {
                    self.composer.cursor_position = idx;
                    true
                } else {
                    false
                }
            }
            (KeyCode::Right, false, false) if !shift && pos < self.composer.input_buffer.len() => {
                if let Some(ch) = self.composer.input_buffer[pos..].chars().next() {
                    self.composer.cursor_position = pos + ch.len_utf8();
                    true
                } else {
                    false
                }
            }
            (KeyCode::Up, false, false) if !shift => {
                if self.move_composer_cursor_vertical(-1) {
                    true
                } else if (self.composer.input_buffer.is_empty()
                    && self.composer.pending_attachments.is_empty()
                    && self.composer.editing_queued.is_none()
                    && self.begin_edit_latest_queued_prompt_for_active())
                    || self.recall_composer_history(true)
                {
                    history_recalled = true;
                    true
                } else {
                    false
                }
            }
            (KeyCode::Down, false, false) if !shift => {
                if self.move_composer_cursor_vertical(1) {
                    true
                } else if self.recall_composer_history(false) {
                    history_recalled = true;
                    true
                } else {
                    false
                }
            }
            (KeyCode::PageUp, false, false) if !shift => {
                self.scroll_target_transcript(TranscriptScroll::Up(10));
                true
            }
            (KeyCode::PageDown, false, false) if !shift => {
                self.scroll_target_transcript(TranscriptScroll::Down(10));
                true
            }
            _ => false,
        };
        if (!is_vertical && (handled || self.composer.input_buffer != prev_buf)) || history_recalled
        {
            self.composer.composer_desired_col = None;
        }
        if history_recalled {
            if !matches!(key.code, KeyCode::Enter) {
                self.interaction.status_notice = None;
            }
            self.worktree_panel.worktree_autocomplete_open = false;
            self.worktree_panel.worktree_autocomplete_idx = 0;
            self.composer.composer_completion = None;
            self.composer.composer_completion_dismissed = true;
            self.composer.slash_popup_dismissed = true;
            self.composer.slash_popup_idx = 0;
        } else if handled && self.composer.input_buffer != prev_buf {
            self.composer.composer_history.reset_navigation();
            if !matches!(key.code, KeyCode::Enter) {
                self.interaction.status_notice = None;
            }
            self.composer.composer_completion_dismissed = false;
            self.composer.slash_popup_dismissed = false;
            self.composer.slash_popup_idx = 0;
            self.sync_worktree_autocomplete(true);
            self.sync_composer_completion();
        } else if handled && !self.composer.composer_completion_dismissed {
            self.sync_composer_completion();
        }
        if self.composer.input_buffer != prev_buf && self.composer.input_buffer.trim().is_empty() {
            self.promote_eligible_deferred_permissions();
        }
        handled
    }
}
