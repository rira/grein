use crossterm::event::{KeyCode, KeyEvent};

use crate::engine_port::SideQuestionContextMode;
use crate::render::side_question_modal::side_question_max_scroll;
use crate::selection::SelectionPane;
use crate::ui::SingleLineInput;

use super::editing::is_paste_key;
use super::types::{App, AppAction, OverlayModal};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SideQuestionExchange {
    pub question: String,
    pub answer: String,
    pub thought: String,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SideQuestionModal {
    pub context_mode: SideQuestionContextMode,
    pub thread_id: Option<String>,
    pub acp_session_id: Option<String>,
    pub question_id: String,
    pub exchanges: Vec<SideQuestionExchange>,
    pub input: SingleLineInput,
    pub streaming: bool,
    pub scroll_offset: u16,
    pub auto_follow: bool,
}

impl SideQuestionModal {
    pub fn new(
        context_mode: SideQuestionContextMode,
        thread_id: Option<String>,
        question_id: String,
    ) -> Self {
        Self {
            context_mode,
            thread_id,
            acp_session_id: None,
            question_id,
            exchanges: Vec::new(),
            input: SingleLineInput::default(),
            streaming: false,
            scroll_offset: 0,
            auto_follow: true,
        }
    }

    pub fn mode_badge(&self) -> &'static str {
        match self.context_mode {
            SideQuestionContextMode::Btw => "/:btw [thread context]",
            SideQuestionContextMode::Ask => "/:ask [fresh]",
        }
    }

    pub fn latest_answer_text(&self) -> Option<&str> {
        self.exchanges
            .iter()
            .rev()
            .find_map(|ex| {
                let trimmed = ex.answer.trim();
                (!trimmed.is_empty()).then_some(trimmed)
            })
    }

    pub fn apply_chunk(&mut self, question_id: &str, text: &str, thought: bool) -> bool {
        if self.question_id != question_id {
            return false;
        }
        if let Some(last) = self.exchanges.last_mut() {
            if thought {
                last.thought.push_str(text);
            } else {
                last.answer.push_str(text);
            }
        }
        true
    }

    pub fn apply_completed(
        &mut self,
        question_id: &str,
        acp_session_id: String,
        answer: String,
        context_mode: SideQuestionContextMode,
    ) -> bool {
        if self.question_id != question_id {
            return false;
        }
        self.context_mode = context_mode;
        if !acp_session_id.trim().is_empty() {
            self.acp_session_id = Some(acp_session_id);
        }
        if let Some(last) = self.exchanges.last_mut() {
            if !answer.is_empty() {
                last.answer = answer;
            }
            last.thought.clear();
        }
        self.streaming = false;
        true
    }

    pub fn apply_error(&mut self, question_id: &str, message: String) -> bool {
        if self.question_id != question_id {
            return false;
        }
        if let Some(last) = self.exchanges.last_mut() {
            last.error = Some(message);
            last.thought.clear();
        } else {
            self.exchanges.push(SideQuestionExchange {
                question: String::new(),
                answer: String::new(),
                thought: String::new(),
                error: Some(message),
            });
        }
        self.streaming = false;
        true
    }
}

impl App {
    pub fn side_question(&self) -> Option<&SideQuestionModal> {
        self.modals.side_question()
    }

    pub(crate) fn next_side_question_id(&mut self) -> String {
        let seq = self.modals.next_side_question_seq();
        format!("sq-{seq}")
    }

    pub fn open_side_question_modal(
        &mut self,
        mode: SideQuestionContextMode,
        initial_prompt: Option<&str>,
    ) {
        if mode == SideQuestionContextMode::Btw
            && (self.active_is_group() || self.active_is_terminal())
        {
            self.interaction.status_notice = Some(
                "Use /:ask for a fresh side question on a terminal or group thread".to_string(),
            );
            return;
        }
        self.prepare_for_modal();
        let thread_id = (!self.thread_store.active_thread_id.is_empty())
            .then(|| self.thread_store.active_thread_id.clone());
        let question_id = self.next_side_question_id();
        self.modals.active = Some(OverlayModal::SideQuestion(SideQuestionModal::new(
            mode,
            thread_id,
            question_id,
        )));
        if let Some(prompt) = initial_prompt.map(str::trim).filter(|s| !s.is_empty()) {
            self.submit_side_question_prompt(prompt.to_string());
        }
    }

    pub fn submit_side_question_prompt(&mut self, prompt: String) {
        let trimmed = prompt.trim().to_string();
        if trimmed.is_empty() {
            return;
        }
        let next_qid = self.next_side_question_id();
        let Some(sq) = self.modals.side_question_mut() else {
            return;
        };
        if sq.streaming {
            return;
        }
        if !sq.exchanges.is_empty() {
            sq.question_id = next_qid;
        }
        let question_id = sq.question_id.clone();
        let thread_id = sq.thread_id.clone();
        let context_mode = sq.context_mode;
        let acp_session_id = sq.acp_session_id.clone();
        sq.exchanges.push(SideQuestionExchange {
            question: trimmed.clone(),
            answer: String::new(),
            thought: String::new(),
            error: None,
        });
        sq.streaming = true;
        sq.auto_follow = true;

        self.pending_actions
            .push_back(AppAction::SubmitSideQuestion {
                thread_id,
                question_id,
                prompt: trimmed,
                context_mode,
                acp_session_id,
            });
    }

    pub fn close_side_question_modal(&mut self) {
        self.interaction.side_question_modal_hit_map = None;
        if self
            .interaction
            .pane_selection
            .as_ref()
            .is_some_and(|s| s.pane == SelectionPane::SideQuestion)
        {
            self.clear_pane_selection();
        }
        if !matches!(self.modals.active, Some(OverlayModal::SideQuestion(_))) {
            return;
        }
        if let Some(OverlayModal::SideQuestion(sq)) = self.modals.active.take() {
            let target_id = sq
                .acp_session_id
                .or_else(|| (sq.streaming || !sq.exchanges.is_empty()).then_some(sq.question_id));
            if let Some(acp_session_id) = target_id {
                self.pending_actions
                    .push_back(AppAction::CloseSideQuestion {
                        thread_id: sq.thread_id,
                        acp_session_id,
                    });
            }
        }
    }

    pub(crate) fn scroll_side_question_modal(&mut self, delta: i32) {
        let max_scroll = self
            .interaction
            .last_frame_area
            .and_then(|area| {
                self.modals
                    .side_question()
                    .map(|sq| side_question_max_scroll(area, sq, &self.ui_prefs.theme_palette))
            });
        let Some(sq) = self.modals.side_question_mut() else {
            return;
        };
        let ceiling = max_scroll.unwrap_or(u16::MAX);
        let base = if sq.auto_follow {
            ceiling
        } else {
            sq.scroll_offset.min(ceiling)
        };
        if delta < 0 {
            let step = delta.unsigned_abs().min(u16::MAX as u32) as u16;
            sq.scroll_offset = base.saturating_sub(step);
            sq.auto_follow = false;
        } else if delta > 0 {
            let step = (delta as u32).min(u16::MAX as u32) as u16;
            let next = base.saturating_add(step).min(ceiling);
            sq.scroll_offset = next;
            if max_scroll.is_some_and(|m| next >= m) {
                sq.auto_follow = true;
            }
        }
    }

    pub fn has_copyable_side_question_selection(&self) -> bool {
        self.interaction
            .pane_selection
            .as_ref()
            .is_some_and(|s| s.pane == SelectionPane::SideQuestion && s.is_copyable())
    }

    pub fn copy_side_question_selection_or_answer(&mut self) -> bool {
        if self.has_copyable_side_question_selection() {
            self.copy_active_selection()
        } else {
            self.copy_side_question_answer()
        }
    }

    pub(super) fn copy_side_question_answer(&mut self) -> bool {
        let Some(answer) = self
            .modals
            .side_question()
            .and_then(SideQuestionModal::latest_answer_text)
            .map(str::to_string)
        else {
            self.interaction.status_notice = Some("No answer to copy yet".to_string());
            return false;
        };
        self.finish_copy_to_clipboard("side-question answer", answer);
        true
    }

    pub(super) fn handle_key_side_question_modal(
        &mut self,
        key: KeyEvent,
        ctrl: bool,
        alt: bool,
        shift: bool,
    ) {
        match (key.code, ctrl, alt, shift) {
            (KeyCode::Esc, false, false, _) => {
                if self
                    .interaction
                    .pane_selection
                    .as_ref()
                    .is_some_and(|s| s.pane == SelectionPane::SideQuestion)
                {
                    self.clear_pane_selection();
                } else {
                    self.close_side_question_modal();
                }
            }
            (KeyCode::Char('c' | 'C'), true, false, false) => {
                if self.has_copyable_side_question_selection() {
                    self.copy_active_selection();
                } else {
                    self.close_side_question_modal();
                }
            }
            (KeyCode::Char('c' | 'C'), true, false, true)
            | (KeyCode::Char('y' | 'Y'), true, false, false)
            | (KeyCode::Char('c' | 'C'), false, true, false) => {
                self.copy_side_question_selection_or_answer();
            }
            (KeyCode::PageUp, false, false, _) | (KeyCode::Char('u' | 'U'), true, false, _) => {
                self.scroll_side_question_modal(-8);
            }
            (KeyCode::PageDown, false, false, _) | (KeyCode::Char('d' | 'D'), true, false, _) => {
                self.scroll_side_question_modal(8);
            }
            (KeyCode::Up, false, false, false) => {
                self.scroll_side_question_modal(-1);
            }
            (KeyCode::Down, false, false, false) => {
                self.scroll_side_question_modal(1);
            }
            (KeyCode::Home, false, false, _)
                if self
                    .modals
                    .side_question()
                    .is_some_and(|sq| sq.input.buffer.is_empty()) =>
            {
                if let Some(sq) = self.modals.side_question_mut() {
                    sq.scroll_offset = 0;
                    sq.auto_follow = false;
                }
            }
            (KeyCode::End, false, false, _)
                if self
                    .modals
                    .side_question()
                    .is_some_and(|sq| sq.input.buffer.is_empty()) =>
            {
                if let Some(sq) = self.modals.side_question_mut() {
                    sq.auto_follow = true;
                }
            }
            (KeyCode::Enter, false, false, false) => {
                let prompt_opt = self.modals.side_question_mut().and_then(|sq| {
                    if sq.streaming || sq.input.buffer.trim().is_empty() {
                        None
                    } else {
                        let text = sq.input.buffer.clone();
                        sq.input.clear();
                        Some(text)
                    }
                });
                if let Some(prompt) = prompt_opt {
                    self.submit_side_question_prompt(prompt);
                }
            }
            _ if is_paste_key(key) => {
                self.paste_from_clipboard();
            }
            _ => {
                if let Some(sq) = self.modals.side_question_mut() {
                    let _ = sq.input.apply_key(key, true);
                }
            }
        }
    }
}
