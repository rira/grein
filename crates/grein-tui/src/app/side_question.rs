use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::engine_port::SideQuestionContextMode;
use crate::features::side_question::{
    close_modal_effects, copy_selection_or_answer, handle_modal_key, scroll_modal,
    submit_modal_prompt, validate_open_mode,
};
use crate::features::{FeatureId, HostEffect, NoticeKind};
use crate::selection::SelectionPane;
use crate::ui::SingleLineInput;

use super::types::{App, OverlayModal};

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
        if let Some(msg) =
            validate_open_mode(mode, self.active_is_group(), self.active_is_terminal())
        {
            self.apply_host_effects_for(
                Some(FeatureId::SideQuestions),
                vec![HostEffect::ShowNotice {
                    kind: NoticeKind::Info,
                    message: msg.to_string(),
                    detail: None,
                }],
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
        let needs_new_qid = self
            .modals
            .side_question()
            .is_some_and(|sq| !sq.streaming && !sq.exchanges.is_empty());
        let next_qid = if needs_new_qid {
            self.next_side_question_id()
        } else {
            String::new()
        };
        let effects = {
            let Some(sq) = self.modals.side_question_mut() else {
                return;
            };
            submit_modal_prompt(sq, &next_qid, trimmed)
        };
        self.apply_host_effects_for(Some(FeatureId::SideQuestions), effects);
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
            let effects = close_modal_effects(sq);
            self.apply_host_effects_for(Some(FeatureId::SideQuestions), effects);
        }
    }

    pub(crate) fn scroll_side_question_modal(&mut self, delta: i32) {
        let (host, modals) = self.host_view_for_modals();
        if let Some(sq) = modals.side_question_mut() {
            scroll_modal(sq, delta, &host);
        }
    }

    pub fn has_copyable_side_question_selection(&self) -> bool {
        self.interaction
            .pane_selection
            .as_ref()
            .is_some_and(|s| s.pane == SelectionPane::SideQuestion && s.is_copyable())
    }

    pub fn copy_side_question_selection_or_answer(&mut self) -> bool {
        let effect = copy_selection_or_answer(
            self.modals.side_question(),
            self.has_copyable_side_question_selection(),
        );
        match effect {
            HostEffect::CopyActiveSelection => self.copy_active_selection(),
            HostEffect::CopyText { .. } => {
                self.apply_host_effects_for(Some(FeatureId::SideQuestions), vec![effect]);
                true
            }
            other => {
                self.apply_host_effects_for(Some(FeatureId::SideQuestions), vec![other]);
                false
            }
        }
    }

    pub(super) fn copy_side_question_answer(&mut self) -> bool {
        let effect = copy_selection_or_answer(self.modals.side_question(), false);
        let copied = matches!(effect, HostEffect::CopyText { .. });
        self.apply_host_effects_for(Some(FeatureId::SideQuestions), vec![effect]);
        copied
    }

    pub(super) fn handle_key_side_question_modal(
        &mut self,
        key: KeyEvent,
        _ctrl: bool,
        _alt: bool,
        _shift: bool,
    ) {
        let has_sq_pane_sel = self
            .interaction
            .pane_selection
            .as_ref()
            .is_some_and(|s| s.pane == SelectionPane::SideQuestion);
        let has_sq_copyable_sel = self.has_copyable_side_question_selection();
        let needs_new_qid = key.code == KeyCode::Enter
            && !key.modifiers.intersects(
                KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SHIFT,
            )
            && self.modals.side_question().is_some_and(|sq| {
                !sq.streaming && !sq.exchanges.is_empty() && !sq.input.buffer.trim().is_empty()
            });
        let next_qid = if needs_new_qid {
            self.next_side_question_id()
        } else {
            String::new()
        };
        let outcome = {
            let (mut host, modals) = self.host_view_for_modals();
            // Only SideQuestion pane selections override Esc/Ctrl+C inside the modal.
            host.has_pane_selection = has_sq_pane_sel;
            host.has_copyable_selection = has_sq_copyable_sel;
            let Some(sq) = modals.side_question_mut() else {
                return;
            };
            handle_modal_key(sq, &next_qid, key, &host)
        };
        self.apply_host_effects_for(Some(FeatureId::SideQuestions), outcome.effects);
    }
}
