use std::path::{Path, PathBuf};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::clipboard::is_image_validation_error;

use super::transcript_ops::TranscriptScroll;
use super::types::{ActiveModal, App, AppAction, FocusedPane, SidebarView};

pub(super) use crate::search::clamp_char_boundary;

pub(crate) fn is_altgr_char(c: char, ctrl: bool, alt: bool) -> bool {
    (!ctrl && !alt) || (ctrl && alt && !c.is_ascii_control())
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

fn attachment_size_kb(att: &grein_core::ImageAttachment) -> usize {
    let raw = att
        .data_base64
        .split_once(";base64,")
        .map_or(att.data_base64.as_str(), |(_, b)| b)
        .trim();
    if raw.is_empty() {
        return 0;
    }
    let padding = raw.bytes().rev().take(2).filter(|&b| b == b'=').count();
    let decoded = (raw.len() * 3 / 4).saturating_sub(padding);
    if decoded == 0 {
        0
    } else {
        decoded.div_ceil(1024).max(1)
    }
}

fn decode_percent_encoded_path(raw: &str) -> Option<String> {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hi = (bytes[i + 1] as char).to_digit(16);
            let lo = (bytes[i + 2] as char).to_digit(16);
            if let (Some(h), Some(l)) = (hi, lo) {
                out.push(((h << 4) | l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).ok()
}

fn decode_file_uri(uri: &str) -> Option<String> {
    let rest = uri.get(7..)?;
    let path_part = if rest
        .get(..10)
        .is_some_and(|p| p.eq_ignore_ascii_case("localhost/"))
    {
        &rest[9..]
    } else if rest.starts_with('/') {
        rest
    } else {
        return None;
    };
    decode_percent_encoded_path(path_part)
}

fn unescape_double_quoted(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            if let Some(next) = chars.next() {
                if matches!(next, '"' | '\\' | '$' | '`') {
                    out.push(next);
                } else {
                    out.push('\\');
                    out.push(next);
                }
            } else {
                out.push('\\');
            }
        } else {
            out.push(ch);
        }
    }
    out
}

fn unescape_shell_path(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            if let Some(next) = chars.next() {
                out.push(next);
            } else {
                out.push('\\');
            }
        } else {
            out.push(ch);
        }
    }
    out
}

fn expand_home_prefix(candidate: &str) -> Option<PathBuf> {
    let home = std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    crate::autocomplete::provider::shell_path::expand_tilde_with_home(candidate, home.as_deref())
}

fn has_supported_image_extension(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "tif" | "tiff" | "heic" | "heif"
    )
}

fn parse_local_image_path_candidate(text: &str) -> Option<PathBuf> {
    let trimmed = text.trim();
    if trimmed.is_empty() || trimmed.contains('\n') || trimmed.contains('\r') {
        return None;
    }
    let decoded = if trimmed.len() >= 2 && trimmed.starts_with('\'') && trimmed.ends_with('\'') {
        trimmed[1..trimmed.len() - 1].replace("'\\''", "'")
    } else if trimmed.len() >= 2 && trimmed.starts_with('"') && trimmed.ends_with('"') {
        unescape_double_quoted(&trimmed[1..trimmed.len() - 1])
    } else if trimmed
        .get(..7)
        .is_some_and(|p| p.eq_ignore_ascii_case("file://"))
    {
        decode_file_uri(trimmed)?
    } else {
        unescape_shell_path(trimmed)
    };
    expand_home_prefix(&decoded)
}

fn try_attach_image_from_pasted_path(
    text: &str,
) -> Result<Option<grein_core::ImageAttachment>, String> {
    let Some(path) = parse_local_image_path_candidate(text) else {
        return Ok(None);
    };
    if !has_supported_image_extension(&path) {
        return Ok(None);
    }
    let Ok(meta) = std::fs::metadata(&path) else {
        return Ok(None);
    };
    if !meta.is_file() {
        return Ok(None);
    }
    if meta.len() > crate::clipboard::MAX_CLIPBOARD_IMAGE_BYTES as u64 {
        return Err(format!(
            "clipboard image exceeds 10 MiB limit ({} bytes)",
            meta.len()
        ));
    }
    let Ok(bytes) = std::fs::read(&path) else {
        return Ok(None);
    };
    if crate::clipboard::detect_image_mime_type(&bytes).is_none() {
        return Ok(None);
    }
    let mut attachment = match crate::clipboard::encode_image_attachment(&bytes)? {
        Some(att) => att,
        None => return Ok(None),
    };
    attachment.label = path
        .file_name()
        .and_then(|name| name.to_str())
        .map(str::to_string);
    Ok(Some(attachment))
}

impl App {
    fn can_attach_image_in_composer(&self) -> bool {
        !self.has_active_modal()
            && !self.transcript_search.editing
            && self.focused_pane == FocusedPane::Composer
            && !self.active_is_group()
            && !self.active_is_terminal()
    }

    fn push_attached_image(&mut self, att: grein_core::ImageAttachment) {
        let kb = attachment_size_kb(&att);
        let mime = att.mime_type.clone();
        self.pending_attachments.push(att);
        self.status_notice = Some(format!("Attached {mime} ({kb} KB)"));
        self.sync_focus_out();
    }

    fn try_paste_clipboard_image(&mut self) -> Option<Result<(), String>> {
        match self.services.clipboard.read_image() {
            Ok(Some(att)) => {
                self.push_attached_image(att);
                Some(Ok(()))
            }
            Ok(None) => None,
            Err(err) => Some(Err(err)),
        }
    }

    pub(super) fn paste_from_clipboard(&mut self) -> bool {
        if self.async_clipboard {
            let prefer_image = self.can_attach_image_in_composer();
            self.pending_actions.push_back(AppAction::PasteClipboard {
                prefer_image,
                primary: false,
            });
            return true;
        }
        if self.can_attach_image_in_composer() {
            match self.try_paste_clipboard_image() {
                Some(Ok(())) => return true,
                Some(Err(img_err)) => {
                    if is_image_validation_error(&img_err) {
                        self.status_notice = Some(format!("Paste failed: {img_err}"));
                        return false;
                    }
                    return match self.services.clipboard.read_clipboard() {
                        Ok(text) if !text.is_empty() => self.handle_paste_event(&text),
                        Ok(_) | Err(_) => {
                            self.status_notice = Some(format!("Paste failed: {img_err}"));
                            false
                        }
                    };
                }
                None => {}
            }
        }
        match self.services.clipboard.read_clipboard() {
            Ok(text) if !text.is_empty() => self.handle_paste_event(&text),
            Ok(_) => {
                self.status_notice = Some("Clipboard is empty".to_string());
                false
            }
            Err(err) => {
                self.status_notice = Some(format!("Paste failed: {err}"));
                false
            }
        }
    }

    pub(super) fn paste_primary_or_clipboard(&mut self) -> bool {
        if self.async_clipboard {
            self.pending_actions.push_back(AppAction::PasteClipboard {
                prefer_image: false,
                primary: true,
            });
            return true;
        }
        match self.read_primary_or_clipboard() {
            Ok(text) if !text.is_empty() => self.handle_paste_event(&text),
            Ok(_) => true,
            Err(err) => {
                self.status_notice = Some(format!("Paste failed: {err}"));
                false
            }
        }
    }

    pub fn apply_clipboard_pasted(
        &mut self,
        prefer_image: bool,
        primary: bool,
        image: Option<grein_core::ImageAttachment>,
        text: Option<String>,
        err: Option<String>,
    ) -> bool {
        if let Some(att) = image {
            if self.can_attach_image_in_composer() {
                self.push_attached_image(att);
                return true;
            }
            return false;
        }
        if let Some(err_msg) = err {
            self.status_notice = Some(format!("Paste failed: {err_msg}"));
            return false;
        }
        match text {
            Some(t) if !t.is_empty() => self.handle_paste_event(&t),
            Some(_) => {
                if !primary {
                    self.status_notice = Some("Clipboard is empty".to_string());
                }
                false
            }
            None => {
                if prefer_image && !primary {
                    self.status_notice = Some("Clipboard is empty".to_string());
                }
                false
            }
        }
    }

    pub fn handle_paste_event(&mut self, text: &str) -> bool {
        self.sync_focus_in();
        if let Some(modal) = self.top_modal() {
            let handled = match modal {
                ActiveModal::Settings => {
                    if let Some(ref mut picker) = self.theme_picker {
                        if picker.active_tab == crate::theme::SettingsModalTab::Colors {
                            if let Some(ref mut buf) = picker.color_input {
                                let clean = sanitize_color_paste(text);
                                if clean.is_empty() {
                                    return false;
                                }
                                buf.push_str(&clean);
                                picker.color_error = None;
                                true
                            } else {
                                false
                            }
                        } else {
                            false
                        }
                    } else {
                        false
                    }
                }
                ActiveModal::Palette => {
                    let single_line: String =
                        text.chars().filter(|&c| c != '\r' && c != '\n').collect();
                    let pos = clamp_char_boundary(&self.palette_input, self.palette_cursor);
                    self.palette_input.insert_str(pos, &single_line);
                    self.palette_cursor = pos + single_line.len();
                    self.palette_match_idx = 0;
                    true
                }
                ActiveModal::SessionPicker => self.paste_into_session_picker(text),
                ActiveModal::QuickSwitcher => self.paste_into_quick_switcher(text),
                ActiveModal::Help => {
                    if self.help_filter_active {
                        let single_line: String =
                            text.chars().filter(|&c| c != '\r' && c != '\n').collect();
                        if !single_line.is_empty() {
                            self.help_filter_query.push_str(&single_line);
                            self.help_scroll_offset = 0;
                        }
                        true
                    } else {
                        false
                    }
                }
                ActiveModal::Permission
                | ActiveModal::ProfileEnterConfirm
                | ActiveModal::WorktreeDelete
                | ActiveModal::ThreadDelete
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
        if self.focused_pane == FocusedPane::Terminal && !self.active_is_group() {
            if text.is_empty() || self.is_terminal_exited(&self.active_thread_id) {
                return false;
            }
            let bracketed = self
                .pty_screens
                .get(&self.active_thread_id)
                .is_some_and(|s| s.bracketed_paste);
            let bytes = crate::vt_input::encode_paste(text, bracketed);
            if !bytes.is_empty() {
                self.pending_actions.push_back(AppAction::PtyWrite {
                    thread_id: self.active_thread_id.clone(),
                    bytes,
                });
            }
            self.sync_focus_out();
            return true;
        }
        if self.focused_pane == FocusedPane::Tree {
            let single_line: String = text.chars().filter(|&c| c != '\r' && c != '\n').collect();
            if let Some(ref mut prompt) = self.rename_prompt {
                let pos = clamp_char_boundary(&prompt.buffer, prompt.cursor);
                prompt.buffer.insert_str(pos, &single_line);
                prompt.cursor = pos + single_line.len();
                self.sync_focus_out();
                return true;
            }
            if self.sidebar_view == SidebarView::Worktrees && self.worktree_filter_active {
                self.worktree_filter_query.push_str(&single_line);
                self.clamp_worktree_selection();
                self.maybe_fetch_selected_worktree_diff(false);
                self.sync_focus_out();
                return true;
            }
            if self.transcript_search.editing {
                self.transcript_search.query.push_str(&single_line);
                self.recompute_transcript_search_and_scroll();
                self.sync_focus_out();
                return true;
            }
            return false;
        }
        if self.transcript_search.editing {
            let single_line: String = text.chars().filter(|&c| c != '\r' && c != '\n').collect();
            self.transcript_search.query.push_str(&single_line);
            self.recompute_transcript_search_and_scroll();
            self.sync_focus_out();
            return true;
        }
        if self.focused_pane == FocusedPane::Composer && !self.active_is_group() {
            if text.is_empty() {
                if self.can_attach_image_in_composer() {
                    if self.async_clipboard {
                        self.pending_actions.push_back(AppAction::PasteClipboard {
                            prefer_image: true,
                            primary: false,
                        });
                        return true;
                    }
                    return match self.try_paste_clipboard_image() {
                        Some(Ok(())) => true,
                        Some(Err(err)) => {
                            self.status_notice = Some(format!("Paste failed: {err}"));
                            false
                        }
                        None => {
                            self.status_notice = Some("Clipboard is empty".to_string());
                            false
                        }
                    };
                }
                return false;
            }
            if self.can_attach_image_in_composer() {
                match try_attach_image_from_pasted_path(text) {
                    Ok(Some(att)) => {
                        self.push_attached_image(att);
                        return true;
                    }
                    Err(err) => {
                        self.status_notice = Some(format!("Paste failed: {err}"));
                        return false;
                    }
                    Ok(None) => {}
                }
            }
            let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
            let pos = clamp_char_boundary(&self.input_buffer, self.cursor_position);
            self.input_buffer.insert_str(pos, &normalized);
            self.cursor_position = pos + normalized.len();
            self.status_notice = None;
            self.composer_history.reset_navigation();
            self.composer_desired_col = None;
            self.composer_completion_dismissed = false;
            self.slash_popup_dismissed = false;
            self.slash_popup_idx = 0;
            self.sync_worktree_autocomplete(true);
            self.sync_composer_completion();
            self.sync_focus_out();
            return true;
        }
        false
    }

    pub fn composer_input(&self) -> &str {
        &self.input_buffer
    }

    pub fn composer_content(&self) -> &str {
        &self.input_buffer
    }

    pub fn composer_line_count(&self) -> u16 {
        self.input_buffer.split('\n').count().max(1) as u16
    }

    pub fn composer_cursor_2d(&self) -> (u16, u16) {
        let clamped_pos = clamp_char_boundary(&self.input_buffer, self.cursor_position);
        let prefix = &self.input_buffer[..clamped_pos];
        let row = prefix.bytes().filter(|&b| b == b'\n').count() as u16;
        let col = match prefix.rfind('\n') {
            Some(idx) => prefix[idx + 1..].chars().count() as u16,
            None => prefix.chars().count() as u16,
        };
        (col, row)
    }

    pub fn last_submitted_prompt(&self) -> Option<String> {
        self.last_submitted_prompt.clone()
    }

    fn kill_range(&mut self, start: usize, end: usize) {
        let start = clamp_char_boundary(&self.input_buffer, start);
        let end = clamp_char_boundary(&self.input_buffer, end);
        if end > start {
            self.kill_ring = self.input_buffer.drain(start..end).collect();
        }
        self.cursor_position = start;
    }

    fn move_composer_cursor_vertical(&mut self, delta: isize) -> bool {
        let max_width = (self.last_composer_inner_width > 0)
            .then_some(self.last_composer_inner_width as usize);
        let layout = crate::render::layout_composer_visual_rows(
            &self.input_buffer,
            self.cursor_position,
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
            .composer_desired_col
            .get_or_insert(layout.cursor_col as usize);
        let target_row = &layout.rows[target_row_isize as usize];
        let best_byte = target_row
            .stops
            .iter()
            .copied()
            .min_by_key(|&(_, col)| (col.abs_diff(desired_col), usize::from(col > desired_col)))
            .map(|(byte, _)| byte)
            .unwrap_or(self.cursor_position);
        self.cursor_position = clamp_char_boundary(&self.input_buffer, best_byte);
        true
    }

    pub(super) fn handle_key_composer(&mut self, key: KeyEvent) -> bool {
        let prev_buf = self.input_buffer.clone();
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);
        let is_vertical = matches!(key.code, KeyCode::Up | KeyCode::Down) && !ctrl && !alt && !shift;
        let pos = clamp_char_boundary(&self.input_buffer, self.cursor_position);
        let mut history_recalled = false;

        let handled = match (key.code, ctrl, alt) {
            (KeyCode::Enter, _, _) => {
                if key
                    .modifiers
                    .intersects(KeyModifiers::SHIFT | KeyModifiers::CONTROL | KeyModifiers::ALT)
                {
                    self.input_buffer.insert(pos, '\n');
                    self.cursor_position = pos + 1;
                } else {
                    let prompt = std::mem::take(&mut self.input_buffer);
                    self.cursor_position = 0;
                    self.submit_composer_prompt(prompt);
                }
                true
            }
            (KeyCode::Char('j' | 'J'), true, false) => {
                self.input_buffer.insert(pos, '\n');
                self.cursor_position = pos + 1;
                true
            }
            (KeyCode::Char('a' | 'A'), true, false) | (KeyCode::Home, false, false) => {
                self.cursor_position = line_start(&self.input_buffer, pos);
                true
            }
            (KeyCode::Char('e' | 'E'), true, false) | (KeyCode::End, false, false) => {
                self.cursor_position = line_end(&self.input_buffer, pos);
                true
            }
            (KeyCode::Char('b' | 'B'), true, false) => {
                if let Some((idx, _)) = self.input_buffer[..pos].char_indices().next_back() {
                    self.cursor_position = idx;
                } else {
                    self.cursor_position = 0;
                }
                true
            }
            (KeyCode::Char('f' | 'F'), true, false) => {
                if let Some(ch) = self.input_buffer[pos..].chars().next() {
                    self.cursor_position = pos + ch.len_utf8();
                } else {
                    self.cursor_position = self.input_buffer.len();
                }
                true
            }
            (KeyCode::Char('d' | 'D'), true, false) => {
                self.cursor_position = pos;
                if pos < self.input_buffer.len() {
                    self.input_buffer.remove(pos);
                }
                true
            }
            (KeyCode::Char('k' | 'K'), true, false) => {
                let end = line_end(&self.input_buffer, pos);
                let kill_end = if pos < end {
                    end
                } else if pos < self.input_buffer.len() {
                    pos + 1
                } else {
                    pos
                };
                self.kill_range(pos, kill_end);
                true
            }
            (KeyCode::Char('u' | 'U'), true, false) => {
                if self.input_buffer.is_empty() && !self.pending_attachments.is_empty() {
                    self.pending_attachments.clear();
                    self.status_notice = Some("Cleared attachments".to_string());
                } else {
                    let start = line_start(&self.input_buffer, pos);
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
                let start = prev_word_boundary(&self.input_buffer, pos);
                self.kill_range(start, pos);
                true
            }
            (KeyCode::Char('d' | 'D'), false, true)
            | (KeyCode::Delete, true, false)
            | (KeyCode::Delete, false, true) => {
                let end = next_word_boundary(&self.input_buffer, pos);
                self.kill_range(pos, end);
                true
            }
            (KeyCode::Left, true, false)
            | (KeyCode::Left, false, true)
            | (KeyCode::Char('b' | 'B'), false, true)
                if !shift || matches!(key.code, KeyCode::Char(_)) =>
            {
                self.cursor_position = prev_word_boundary(&self.input_buffer, pos);
                true
            }
            (KeyCode::Right, true, false)
            | (KeyCode::Right, false, true)
            | (KeyCode::Char('f' | 'F'), false, true)
                if !shift || matches!(key.code, KeyCode::Char(_)) =>
            {
                self.cursor_position = next_word_boundary(&self.input_buffer, pos);
                true
            }
            (KeyCode::Char('y' | 'Y'), true, false) => {
                if !self.kill_ring.is_empty() {
                    self.input_buffer.insert_str(pos, &self.kill_ring);
                    self.cursor_position = pos + self.kill_ring.len();
                } else {
                    self.cursor_position = pos;
                }
                true
            }
            _ if is_paste_key(key) => {
                self.paste_from_clipboard();
                true
            }
            (KeyCode::Char(c), _, _) if is_altgr_char(c, ctrl, alt) => {
                self.input_buffer.insert(pos, c);
                self.cursor_position = pos + c.len_utf8();
                true
            }
            (KeyCode::Backspace, false, false)
                if pos == 0
                    && self.input_buffer.is_empty()
                    && !self.pending_attachments.is_empty() =>
            {
                self.pending_attachments.pop();
                let remaining = self.pending_attachments.len();
                self.status_notice = Some(if remaining == 0 {
                    "Removed attachment".to_string()
                } else {
                    format!("Removed attachment ({remaining} remaining)")
                });
                true
            }
            (KeyCode::Backspace, false, false) if pos > 0 => {
                if let Some((idx, _)) = self.input_buffer[..pos].char_indices().next_back() {
                    self.input_buffer.remove(idx);
                    self.cursor_position = idx;
                    true
                } else {
                    false
                }
            }
            (KeyCode::Delete, false, false) if pos < self.input_buffer.len() => {
                self.input_buffer.remove(pos);
                self.cursor_position = pos;
                true
            }
            (KeyCode::Left, false, false) if !shift && pos > 0 => {
                if let Some((idx, _)) = self.input_buffer[..pos].char_indices().next_back() {
                    self.cursor_position = idx;
                    true
                } else {
                    false
                }
            }
            (KeyCode::Right, false, false) if !shift && pos < self.input_buffer.len() => {
                if let Some(ch) = self.input_buffer[pos..].chars().next() {
                    self.cursor_position = pos + ch.len_utf8();
                    true
                } else {
                    false
                }
            }
            (KeyCode::Up, false, false) if !shift => {
                if self.move_composer_cursor_vertical(-1) {
                    true
                } else if self.recall_composer_history(true) {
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
        if (!is_vertical && (handled || self.input_buffer != prev_buf)) || history_recalled {
            self.composer_desired_col = None;
        }
        if history_recalled {
            if !matches!(key.code, KeyCode::Enter) {
                self.status_notice = None;
            }
            self.worktree_autocomplete_open = false;
            self.worktree_autocomplete_idx = 0;
            self.composer_completion = None;
            self.composer_completion_dismissed = true;
            self.slash_popup_dismissed = true;
            self.slash_popup_idx = 0;
        } else if handled && self.input_buffer != prev_buf {
            self.composer_history.reset_navigation();
            if !matches!(key.code, KeyCode::Enter) {
                self.status_notice = None;
            }
            self.composer_completion_dismissed = false;
            self.slash_popup_dismissed = false;
            self.slash_popup_idx = 0;
            self.sync_worktree_autocomplete(true);
            self.sync_composer_completion();
        } else if handled && !self.composer_completion_dismissed {
            self.sync_composer_completion();
        }
        handled
    }
}
