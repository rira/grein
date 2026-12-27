use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::{Position, Rect};
use ratatui::Frame;

use crate::app::{is_paste_key, AppAction, SideQuestionExchange, SideQuestionModal};
use crate::engine_port::SideQuestionContextMode;
use crate::render::side_question_modal::{
    render_side_question_modal_with_parts, side_question_max_scroll, side_question_popup_area,
};

use super::spi::{
    FeatureCommandSpec, FeatureDescriptor, FeatureEventOutcome, FeatureId, FeatureKeybindSpec,
    FeatureKind, HostEffect, HostView, KeyScope, ModalFeatureComponent, NoticeKind,
};

const BTW_GROUP_OR_TERMINAL_NOTICE: &str =
    "Use /:ask for a fresh side question on a terminal or group thread";

pub static SIDE_QUESTION_DESCRIPTOR: FeatureDescriptor = FeatureDescriptor {
    id: FeatureId::SideQuestions,
    slug: "side-questions",
    name: "Side Questions",
    description: "Read-only side-question overlay modal",
    kind: FeatureKind::Modal,
    commands: &[
        FeatureCommandSpec {
            name: "btw",
            aliases: &[],
            description: "Ask a read-only side question with thread context",
        },
        FeatureCommandSpec {
            name: "ask",
            aliases: &[],
            description: "Ask a fresh context-free side question",
        },
    ],
    keybinds: &[
        FeatureKeybindSpec {
            action_id: "close",
            scope: KeyScope::FeatureView(FeatureId::SideQuestions),
            default_chords: &["esc"],
            description: "Clear selection or close side-question modal",
        },
        FeatureKeybindSpec {
            action_id: "copy_answer",
            scope: KeyScope::FeatureView(FeatureId::SideQuestions),
            default_chords: &["ctrl+y", "alt+c"],
            description: "Copy selection or latest side-question answer",
        },
        FeatureKeybindSpec {
            action_id: "scroll_up",
            scope: KeyScope::FeatureView(FeatureId::SideQuestions),
            default_chords: &["up", "pageup", "ctrl+u"],
            description: "Scroll side-question body up",
        },
        FeatureKeybindSpec {
            action_id: "scroll_down",
            scope: KeyScope::FeatureView(FeatureId::SideQuestions),
            default_chords: &["down", "pagedown", "ctrl+d"],
            description: "Scroll side-question body down",
        },
        FeatureKeybindSpec {
            action_id: "scroll_top",
            scope: KeyScope::FeatureView(FeatureId::SideQuestions),
            default_chords: &["home"],
            description: "Scroll side-question body to top",
        },
        FeatureKeybindSpec {
            action_id: "scroll_bottom",
            scope: KeyScope::FeatureView(FeatureId::SideQuestions),
            default_chords: &["end"],
            description: "Scroll side-question body to bottom",
        },
        FeatureKeybindSpec {
            action_id: "submit",
            scope: KeyScope::FeatureView(FeatureId::SideQuestions),
            default_chords: &["enter"],
            description: "Submit side question",
        },
    ],
};

pub fn validate_open_mode(
    mode: SideQuestionContextMode,
    active_is_group: bool,
    active_is_terminal: bool,
) -> Option<&'static str> {
    if mode == SideQuestionContextMode::Btw && (active_is_group || active_is_terminal) {
        Some(BTW_GROUP_OR_TERMINAL_NOTICE)
    } else {
        None
    }
}

pub fn submit_modal_prompt(
    modal: &mut SideQuestionModal,
    next_qid: &str,
    prompt: String,
) -> Vec<HostEffect> {
    let trimmed = prompt.trim().to_string();
    if trimmed.is_empty() || modal.streaming {
        return Vec::new();
    }
    if !modal.exchanges.is_empty() {
        modal.question_id = next_qid.to_string();
    }
    let question_id = modal.question_id.clone();
    let thread_id = modal.thread_id.clone();
    let context_mode = modal.context_mode;
    let acp_session_id = modal.acp_session_id.clone();
    modal.exchanges.push(SideQuestionExchange {
        question: trimmed.clone(),
        answer: String::new(),
        thought: String::new(),
        error: None,
    });
    modal.streaming = true;
    modal.auto_follow = true;

    vec![HostEffect::QueueAction(AppAction::SubmitSideQuestion {
        thread_id,
        question_id,
        prompt: trimmed,
        context_mode,
        acp_session_id,
    })]
}

pub fn close_modal_effects(modal: SideQuestionModal) -> Vec<HostEffect> {
    let target_id = modal
        .acp_session_id
        .or_else(|| (modal.streaming || !modal.exchanges.is_empty()).then_some(modal.question_id));
    match target_id {
        Some(acp_session_id) => vec![HostEffect::QueueAction(AppAction::CloseSideQuestion {
            thread_id: modal.thread_id,
            acp_session_id,
        })],
        None => Vec::new(),
    }
}

pub fn scroll_modal(modal: &mut SideQuestionModal, delta: i32, host: &HostView<'_>) {
    let max_scroll = host
        .last_frame_area
        .map(|area| side_question_max_scroll(area, modal, host.theme));
    let ceiling = max_scroll.unwrap_or(u16::MAX);
    let base = if modal.auto_follow {
        ceiling
    } else {
        modal.scroll_offset.min(ceiling)
    };
    if delta < 0 {
        let step = delta.unsigned_abs().min(u16::MAX as u32) as u16;
        modal.scroll_offset = base.saturating_sub(step);
        modal.auto_follow = false;
    } else if delta > 0 {
        let step = (delta as u32).min(u16::MAX as u32) as u16;
        let next = base.saturating_add(step).min(ceiling);
        modal.scroll_offset = next;
        if max_scroll.is_some_and(|m| next >= m) {
            modal.auto_follow = true;
        }
    }
}

pub fn copy_selection_or_answer(
    modal: Option<&SideQuestionModal>,
    has_copyable_selection: bool,
) -> HostEffect {
    if has_copyable_selection {
        HostEffect::CopyActiveSelection
    } else if let Some(ans) = modal.and_then(SideQuestionModal::latest_answer_text) {
        HostEffect::CopyText {
            label: "side-question answer",
            text: ans.to_string(),
        }
    } else {
        HostEffect::ShowNotice {
            kind: NoticeKind::Info,
            message: "No answer to copy yet".to_string(),
            detail: None,
        }
    }
}

pub fn handle_modal_key(
    modal: &mut SideQuestionModal,
    next_qid: &str,
    key: KeyEvent,
    host: &HostView<'_>,
) -> FeatureEventOutcome {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    let shift = key.modifiers.contains(KeyModifiers::SHIFT);

    match (key.code, ctrl, alt, shift) {
        (KeyCode::Esc, false, false, _) => {
            if host.has_pane_selection {
                FeatureEventOutcome::with_effect(HostEffect::ClearPaneSelection)
            } else {
                FeatureEventOutcome::with_effect(HostEffect::CloseSelf)
            }
        }
        (KeyCode::Char('c' | 'C'), true, false, false) => {
            if host.has_copyable_selection {
                FeatureEventOutcome::with_effect(HostEffect::CopyActiveSelection)
            } else {
                FeatureEventOutcome::with_effect(HostEffect::CloseSelf)
            }
        }
        (KeyCode::Char('c' | 'C'), true, false, true)
        | (KeyCode::Char('y' | 'Y'), true, false, false)
        | (KeyCode::Char('c' | 'C'), false, true, false) => FeatureEventOutcome::with_effect(
            copy_selection_or_answer(Some(modal), host.has_copyable_selection),
        ),
        (KeyCode::PageUp, false, false, _) | (KeyCode::Char('u' | 'U'), true, false, _) => {
            scroll_modal(modal, -8, host);
            FeatureEventOutcome::handled_empty()
        }
        (KeyCode::PageDown, false, false, _) | (KeyCode::Char('d' | 'D'), true, false, _) => {
            scroll_modal(modal, 8, host);
            FeatureEventOutcome::handled_empty()
        }
        (KeyCode::Up, false, false, false) => {
            scroll_modal(modal, -1, host);
            FeatureEventOutcome::handled_empty()
        }
        (KeyCode::Down, false, false, false) => {
            scroll_modal(modal, 1, host);
            FeatureEventOutcome::handled_empty()
        }
        (KeyCode::Home, false, false, _) if modal.input.buffer.is_empty() => {
            modal.scroll_offset = 0;
            modal.auto_follow = false;
            FeatureEventOutcome::handled_empty()
        }
        (KeyCode::End, false, false, _) if modal.input.buffer.is_empty() => {
            modal.auto_follow = true;
            FeatureEventOutcome::handled_empty()
        }
        (KeyCode::Enter, false, false, false) => {
            if modal.streaming || modal.input.buffer.trim().is_empty() {
                FeatureEventOutcome::handled_empty()
            } else {
                let text = modal.input.buffer.clone();
                modal.input.clear();
                FeatureEventOutcome::handled(submit_modal_prompt(modal, next_qid, text))
            }
        }
        _ if is_paste_key(key) => FeatureEventOutcome::with_effect(HostEffect::PasteFromClipboard),
        _ => {
            let _ = modal.input.apply_key(key, true);
            FeatureEventOutcome::handled_empty()
        }
    }
}

#[derive(Debug, Default)]
pub struct SideQuestionFeature {
    modal: Option<SideQuestionModal>,
    next_seq: u64,
}

impl SideQuestionFeature {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn modal(&self) -> Option<&SideQuestionModal> {
        self.modal.as_ref()
    }

    pub fn modal_mut(&mut self) -> Option<&mut SideQuestionModal> {
        self.modal.as_mut()
    }

    fn next_question_id(&mut self) -> String {
        self.next_seq = self.next_seq.wrapping_add(1);
        format!("sq-{}", self.next_seq)
    }

    pub fn open(
        &mut self,
        mode: SideQuestionContextMode,
        initial_prompt: Option<&str>,
        host: &HostView<'_>,
    ) -> Vec<HostEffect> {
        if let Some(msg) = validate_open_mode(mode, host.active_is_group, host.active_is_terminal) {
            return vec![HostEffect::ShowNotice {
                kind: NoticeKind::Info,
                message: msg.to_string(),
                detail: None,
            }];
        }
        let mut effects = if let Some(prev) = self.modal.take() {
            close_modal_effects(prev)
        } else {
            Vec::new()
        };
        let thread_id =
            (!host.active_thread_id.is_empty()).then(|| host.active_thread_id.to_string());
        let question_id = self.next_question_id();
        let mut modal = SideQuestionModal::new(mode, thread_id, question_id);
        if let Some(prompt) = initial_prompt.map(str::trim).filter(|s| !s.is_empty()) {
            effects.extend(submit_modal_prompt(&mut modal, "", prompt.to_string()));
        }
        self.modal = Some(modal);
        effects
    }

    pub fn submit_prompt(&mut self, prompt: String) -> Vec<HostEffect> {
        let trimmed = prompt.trim();
        if trimmed.is_empty() {
            return Vec::new();
        }
        let needs_new_qid = self
            .modal
            .as_ref()
            .is_some_and(|m| !m.streaming && !m.exchanges.is_empty());
        let next_qid = if needs_new_qid {
            self.next_question_id()
        } else {
            String::new()
        };
        let Some(ref mut modal) = self.modal else {
            return Vec::new();
        };
        submit_modal_prompt(modal, &next_qid, trimmed.to_string())
    }
}

impl ModalFeatureComponent for SideQuestionFeature {
    fn descriptor(&self) -> &'static FeatureDescriptor {
        &SIDE_QUESTION_DESCRIPTOR
    }

    fn is_active(&self) -> bool {
        self.modal.is_some()
    }

    fn close(&mut self) -> Vec<HostEffect> {
        let Some(modal) = self.modal.take() else {
            return Vec::new();
        };
        close_modal_effects(modal)
    }

    fn on_key(&mut self, key: KeyEvent, host: &HostView<'_>) -> FeatureEventOutcome {
        let Some(ref mut modal) = self.modal else {
            return FeatureEventOutcome::unhandled();
        };
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);
        let needs_new_qid = key.code == KeyCode::Enter
            && !ctrl
            && !alt
            && !shift
            && !modal.streaming
            && !modal.exchanges.is_empty()
            && !modal.input.buffer.trim().is_empty();
        let next_qid = if needs_new_qid {
            self.next_seq = self.next_seq.wrapping_add(1);
            format!("sq-{}", self.next_seq)
        } else {
            String::new()
        };
        let outcome = handle_modal_key(modal, &next_qid, key, host);
        self.finalize_close_if_requested(outcome)
    }

    fn on_mouse(&mut self, mouse: MouseEvent, host: &HostView<'_>) -> FeatureEventOutcome {
        let Some(ref mut modal) = self.modal else {
            return FeatureEventOutcome::unhandled();
        };
        let pos = Position::new(mouse.column, mouse.row);
        let outcome = match mouse.kind {
            MouseEventKind::ScrollUp => {
                scroll_modal(modal, -3, host);
                FeatureEventOutcome::handled_empty()
            }
            MouseEventKind::ScrollDown => {
                scroll_modal(modal, 3, host);
                FeatureEventOutcome::handled_empty()
            }
            MouseEventKind::Down(MouseButton::Left) => {
                let Some(popup_area) = host.last_frame_area.and_then(side_question_popup_area)
                else {
                    return FeatureEventOutcome::unhandled();
                };
                if !popup_area.contains(pos) {
                    FeatureEventOutcome::with_effect(HostEffect::CloseSelf)
                } else {
                    FeatureEventOutcome::handled_empty()
                }
            }
            _ => FeatureEventOutcome::unhandled(),
        };
        self.finalize_close_if_requested(outcome)
    }

    fn render(&mut self, f: &mut Frame<'_>, area: Rect, host: &HostView<'_>) {
        let Some(ref modal) = self.modal else {
            return;
        };
        let _ = render_side_question_modal_with_parts(
            f,
            area,
            modal,
            0,
            None,
            host.has_copyable_selection,
            host.keymap.preset,
            host.theme,
        );
    }
}

impl SideQuestionFeature {
    fn finalize_close_if_requested(
        &mut self,
        mut outcome: FeatureEventOutcome,
    ) -> FeatureEventOutcome {
        if outcome
            .effects
            .iter()
            .any(|effect| matches!(effect, HostEffect::CloseSelf))
        {
            outcome.effects.extend(self.close());
        }
        outcome
    }
}
