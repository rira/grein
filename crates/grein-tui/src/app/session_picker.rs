use std::path::{Component, PathBuf};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseEvent, MouseEventKind};

use crate::autocomplete::provider::shell_path::expand_tilde_with_home;
use crate::engine_port::{AgentSessionListResult, AgentSessionSummary};
use crate::fuzzy::{FuzzyMatcher, UnicodeDpFuzzyMatcher};

use super::editing::{clamp_char_boundary, is_altgr_char, is_paste_key, prev_word_boundary};
use super::types::{App, AppAction, TuiExitReason};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionPickerModal {
    pub thread_id: String,
    pub active_cwd: Option<String>,
    pub provider_id: Option<String>,
    pub query: String,
    pub cursor: usize,
    pub loading: bool,
    pub supported: bool,
    pub stale_daemon: bool,
    pub error: Option<String>,
    pub sessions: Vec<AgentSessionSummary>,
    pub only_this_dir: bool,
    pub selected_idx: usize,
    pub scroll_offset: usize,
}

fn normalize_dir_path(raw: &str) -> Option<PathBuf> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let home = std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .map(PathBuf::from);
    let expanded =
        expand_tilde_with_home(trimmed, home.as_deref()).unwrap_or_else(|| PathBuf::from(trimmed));
    let mut normalized = PathBuf::new();
    for comp in expanded.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    Some(normalized)
}

pub(crate) fn session_matches_cwd(session: &AgentSessionSummary, active_cwd: Option<&str>) -> bool {
    let Some(active) = active_cwd.and_then(normalize_dir_path) else {
        return false;
    };
    let Some(sess_cwd) = session.cwd.as_deref().and_then(normalize_dir_path) else {
        return false;
    };
    sess_cwd == active
}

fn score_session_match(session: &AgentSessionSummary, query: &str) -> Option<(u8, i32)> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return Some((0, 0));
    }
    let tokens: Vec<String> = trimmed
        .split_whitespace()
        .map(str::to_ascii_lowercase)
        .collect();
    if tokens.is_empty() {
        return Some((0, 0));
    }

    let title = session.title.as_deref().unwrap_or("");
    let title_low = title.to_ascii_lowercase();
    let cwd_low = session
        .cwd
        .as_deref()
        .unwrap_or("")
        .to_ascii_lowercase();
    let sid_low = session.session_id.to_ascii_lowercase();
    let updated_low = session
        .updated_at
        .as_deref()
        .unwrap_or("")
        .to_ascii_lowercase();

    let matcher = UnicodeDpFuzzyMatcher;
    let mut worst_tier = 0u8;
    let mut total_score = 0i32;

    for tok in &tokens {
        if title_low.starts_with(tok) {
            total_score += 200;
        } else if title_low.contains(tok) {
            worst_tier = worst_tier.max(1);
            total_score += 120;
        } else if cwd_low.contains(tok) || sid_low.contains(tok) || updated_low.contains(tok) {
            worst_tier = worst_tier.max(2);
            total_score += 60;
        } else {
            let fuzzy = matcher.match_text(title, tok)?;
            worst_tier = worst_tier.max(3);
            total_score += fuzzy.score;
        }
    }

    Some((worst_tier, total_score))
}

impl SessionPickerModal {
    pub fn has_cwd_matches(&self) -> bool {
        let active = self.active_cwd.as_deref();
        self.sessions
            .iter()
            .any(|s| session_matches_cwd(s, active))
    }

    pub fn filtered_sessions(&self) -> Vec<&AgentSessionSummary> {
        let active = self.active_cwd.as_deref();
        let scoped: Vec<(usize, &AgentSessionSummary)> = self
            .sessions
            .iter()
            .enumerate()
            .filter(|(_, s)| !self.only_this_dir || session_matches_cwd(s, active))
            .collect();

        if self.query.trim().is_empty() {
            return scoped.into_iter().map(|(_, s)| s).collect();
        }

        let mut matched: Vec<(u8, i32, usize, &AgentSessionSummary)> = scoped
            .into_iter()
            .filter_map(|(idx, s)| {
                score_session_match(s, &self.query).map(|(tier, score)| (tier, score, idx, s))
            })
            .collect();

        matched.sort_by(|a, b| {
            a.0.cmp(&b.0)
                .then_with(|| b.1.cmp(&a.1))
                .then_with(|| a.2.cmp(&b.2))
        });

        matched.into_iter().map(|(_, _, _, s)| s).collect()
    }

    pub fn clamp_selection(&mut self) {
        let len = self.filtered_sessions().len();
        if len == 0 {
            self.selected_idx = 0;
            self.scroll_offset = 0;
        } else {
            self.selected_idx = self.selected_idx.min(len - 1);
        }
    }
}

impl App {
    pub fn open_session_picker(&mut self, query: &str, from_palette: bool) {
        let thread_id = if from_palette {
            self.selected_or_active_thread_id()
        } else {
            self.active_thread_id.clone()
        };
        let active_cwd = self.effective_thread_cwd(&thread_id);
        let clean_query = query.trim().to_string();
        let cursor = clean_query.len();
        self.prepare_for_modal();
        self.status_notice = None;
        self.session_picker = Some(SessionPickerModal {
            thread_id: thread_id.clone(),
            active_cwd: active_cwd.clone(),
            provider_id: self
                .thread_meta
                .get(&thread_id)
                .and_then(|m| m.agent_provider.clone()),
            query: clean_query,
            cursor,
            loading: true,
            supported: true,
            stale_daemon: false,
            error: None,
            sessions: Vec::new(),
            only_this_dir: active_cwd.is_some(),
            selected_idx: 0,
            scroll_offset: 0,
        });
        self.pending_actions.push_back(AppAction::ListAgentSessions {
            thread_id,
            cwd: active_cwd,
        });
    }

    pub fn apply_agent_sessions_listed(
        &mut self,
        thread_id: &str,
        result: AgentSessionListResult,
    ) {
        let Some(ref mut modal) = self.session_picker else {
            return;
        };
        if !modal.thread_id.is_empty() && modal.thread_id != thread_id {
            return;
        }
        modal.loading = false;
        modal.supported = result.supported;
        modal.stale_daemon = false;
        if result.provider_id.is_some() {
            modal.provider_id = result.provider_id;
        }
        modal.error = None;
        modal.sessions = result.sessions;
        modal.only_this_dir = modal.has_cwd_matches();
        modal.selected_idx = 0;
        modal.scroll_offset = 0;
        modal.clamp_selection();
    }

    pub fn apply_agent_sessions_list_failed(&mut self, thread_id: &str, err: String) {
        let Some(ref mut modal) = self.session_picker else {
            return;
        };
        if !modal.thread_id.is_empty() && modal.thread_id != thread_id {
            return;
        }
        let lower = err.to_ascii_lowercase();
        modal.loading = false;
        modal.stale_daemon = lower.contains("-32601")
            || lower.contains("method not found")
            || lower.contains("outdated")
            || lower.contains("needs to be restarted");
        modal.error = Some(err);
    }

    pub(super) fn paste_into_session_picker(&mut self, text: &str) -> bool {
        let Some(ref mut modal) = self.session_picker else {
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

    pub(super) fn handle_mouse_session_picker(&mut self, mouse: MouseEvent) -> bool {
        let Some(ref mut modal) = self.session_picker else {
            return false;
        };
        let len = modal.filtered_sessions().len();
        match mouse.kind {
            MouseEventKind::ScrollUp => {
                if len > 0 {
                    modal.selected_idx = modal.selected_idx.saturating_sub(1);
                }
                true
            }
            MouseEventKind::ScrollDown => {
                if len > 0 {
                    modal.selected_idx = (modal.selected_idx + 1).min(len - 1);
                }
                true
            }
            _ => false,
        }
    }

    pub(super) fn handle_key_session_picker(&mut self, key: KeyEvent) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);

        if matches!(
            (key.code, ctrl, alt),
            (KeyCode::Esc, false, false) | (KeyCode::Char('c' | 'C'), true, false)
        ) {
            self.session_picker = None;
            return;
        }

        if is_paste_key(key) {
            self.paste_from_clipboard();
            return;
        }

        if self.attached_to_daemon
            && self.session_picker.as_ref().is_some_and(|m| m.stale_daemon)
            && !alt
            && matches!(key.code, KeyCode::Char('r' | 'R'))
        {
            self.session_picker = None;
            self.exit_reason = TuiExitReason::ReloadServer;
            self.should_quit = true;
            return;
        }

        let Some(ref mut modal) = self.session_picker else {
            return;
        };

        let len = modal.filtered_sessions().len();
        let pos = clamp_char_boundary(&modal.query, modal.cursor);

        match (key.code, ctrl, alt) {
            (KeyCode::Tab, false, false) | (KeyCode::Char('a' | 'A'), true, false) => {
                modal.only_this_dir = !modal.only_this_dir;
                modal.selected_idx = 0;
                modal.scroll_offset = 0;
                modal.clamp_selection();
            }
            (KeyCode::Up, false, false) | (KeyCode::Char('p' | 'P'), true, false)
                if !shift || key.code != KeyCode::Up =>
            {
                if len > 0 {
                    modal.selected_idx = modal.selected_idx.saturating_sub(1);
                }
            }
            (KeyCode::Down, false, false) | (KeyCode::Char('n' | 'N'), true, false)
                if !shift || key.code != KeyCode::Down =>
            {
                if len > 0 {
                    modal.selected_idx = (modal.selected_idx + 1).min(len - 1);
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
            (KeyCode::Enter, false, false) => {
                if modal.loading || !modal.supported {
                    return;
                }
                let selected = modal
                    .filtered_sessions()
                    .get(modal.selected_idx)
                    .map(|s| (*s).clone());
                if let Some(session) = selected {
                    let thread_id = modal.thread_id.clone();
                    self.session_picker = None;
                    self.status_notice = Some("Resuming session...".to_string());
                    self.pending_actions.push_back(AppAction::ResumeAgentSession {
                        thread_id,
                        session_id: session.session_id,
                        cwd: session.cwd,
                        title: session.title,
                    });
                }
            }
            (KeyCode::Home, false, false) => {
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

#[cfg(test)]
mod tests {
    use super::*;

    fn make_session_app(count: usize) -> App {
        let mut app = App::new();
        let tid = app.active_thread_id.clone();
        app.open_session_picker("", false);
        let sessions = (0..count)
            .map(|i| AgentSessionSummary {
                session_id: format!("sess-{i:02}"),
                cwd: None,
                title: Some(format!("Session {i:02}")),
                updated_at: None,
            })
            .collect();
        app.apply_agent_sessions_listed(
            &tid,
            AgentSessionListResult {
                supported: true,
                provider_id: Some("claude".to_string()),
                sessions,
            },
        );
        app
    }

    #[test]
    fn ctrl_d_ctrl_u_paging_and_ctrl_e_cursor_end_work_cleanly() {
        let mut app = make_session_app(15);

        app.handle_key_session_picker(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL));
        assert_eq!(app.session_picker.as_ref().unwrap().selected_idx, 10);
        app.handle_key_session_picker(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL));
        assert_eq!(app.session_picker.as_ref().unwrap().selected_idx, 14);
        app.handle_key_session_picker(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
        assert_eq!(app.session_picker.as_ref().unwrap().selected_idx, 4);
        app.handle_key_session_picker(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
        assert_eq!(app.session_picker.as_ref().unwrap().selected_idx, 0);

        for ch in ['s', 'e', 's'] {
            app.handle_key_session_picker(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
        }
        assert_eq!(app.session_picker.as_ref().unwrap().cursor, 3);
        app.handle_key_session_picker(KeyEvent::new(KeyCode::Home, KeyModifiers::NONE));
        assert_eq!(app.session_picker.as_ref().unwrap().cursor, 0);
        app.handle_key_session_picker(KeyEvent::new(KeyCode::Char('e'), KeyModifiers::CONTROL));
        assert_eq!(app.session_picker.as_ref().unwrap().cursor, 3);

        // Non-empty query with cursor > 0 clears query before cursor on Ctrl+U
        app.handle_key_session_picker(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
        assert_eq!(app.session_picker.as_ref().unwrap().query, "");
        assert_eq!(app.session_picker.as_ref().unwrap().cursor, 0);
    }
}
