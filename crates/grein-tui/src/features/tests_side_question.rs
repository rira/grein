use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::backend::TestBackend;
use ratatui::layout::Rect;
use ratatui::Terminal;

use crate::app::{AppAction, SideQuestionExchange};
use crate::engine_port::SideQuestionContextMode;
use crate::keymap::Keymap;
use crate::theme::ThemePalette;

use super::host::FeatureHost;
use super::keybinds::verify_descriptor_collisions;
use super::side_question::{SideQuestionFeature, SIDE_QUESTION_DESCRIPTOR};
use super::spi::{FeatureId, HostEffect, HostView, ModalFeatureComponent, NoticeKind};

fn test_host_view<'a>(theme: &'a ThemePalette, keymap: &'a Keymap) -> HostView<'a> {
    HostView {
        active_thread_id: "thread-1",
        active_is_group: false,
        active_is_terminal: false,
        is_split: false,
        stage_focused: false,
        has_active_modal: true,
        has_pane_selection: false,
        has_copyable_selection: false,
        theme,
        keymap,
        half_page_lines: 10,
        full_page_lines: 20,
        last_frame_area: Some(Rect::new(0, 0, 80, 24)),
    }
}

#[test]
fn descriptor_passes_collision_checks_and_registers_in_feature_host() {
    assert_eq!(SIDE_QUESTION_DESCRIPTOR.id, FeatureId::SideQuestions);
    assert_eq!(SIDE_QUESTION_DESCRIPTOR.slug, "side-questions");
    assert!(verify_descriptor_collisions(&[&SIDE_QUESTION_DESCRIPTOR]).is_ok());

    let mut host = FeatureHost::new();
    host.register_modal(Box::new(SideQuestionFeature::new()))
        .expect("side-question modal registers");
    assert!(host.verify_keybinds().is_ok());
    assert_eq!(
        host.resolve_command("/btw").map(|(d, c)| (d.id, c.name)),
        Some((FeatureId::SideQuestions, "btw"))
    );
    assert_eq!(
        host.resolve_command(":ask").map(|(d, c)| (d.id, c.name)),
        Some((FeatureId::SideQuestions, "ask"))
    );
    assert!(!host.has_active_modal());
}

#[test]
fn open_btw_vs_ask_guards_and_follow_up_increments_question_id() {
    let theme = ThemePalette::default();
    let keymap = Keymap::default();

    let mut group_host = test_host_view(&theme, &keymap);
    group_host.active_is_group = true;
    let mut feature = SideQuestionFeature::new();
    let btw_on_group = feature.open(SideQuestionContextMode::Btw, Some("hi"), &group_host);
    assert!(!feature.is_active());
    assert_eq!(
        btw_on_group,
        vec![HostEffect::ShowNotice {
            kind: NoticeKind::Info,
            message: "Use /:ask for a fresh side question on a terminal or group thread"
                .to_string(),
            detail: None,
        }]
    );

    let mut term_host = test_host_view(&theme, &keymap);
    term_host.active_is_terminal = true;
    let btw_on_term = feature.open(SideQuestionContextMode::Btw, None, &term_host);
    assert!(!feature.is_active());
    assert_eq!(btw_on_term.len(), 1);
    assert!(matches!(btw_on_term[0], HostEffect::ShowNotice { .. }));

    let ask_on_term = feature.open(SideQuestionContextMode::Ask, Some("first q"), &term_host);
    assert!(feature.is_active());
    assert_eq!(
        ask_on_term,
        vec![HostEffect::QueueAction(AppAction::SubmitSideQuestion {
            thread_id: Some("thread-1".to_string()),
            question_id: "sq-1".to_string(),
            prompt: "first q".to_string(),
            context_mode: SideQuestionContextMode::Ask,
            acp_session_id: None,
        })]
    );

    assert!(feature.modal_mut().unwrap().apply_completed(
        "sq-1",
        "acp-42".to_string(),
        "first answer".to_string(),
        SideQuestionContextMode::Ask,
    ));

    let agent_host = test_host_view(&theme, &keymap);
    for ch in ['n', 'e', 'x', 't'] {
        let out = feature.on_key(
            KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE),
            &agent_host,
        );
        assert!(out.handled);
        assert!(out.effects.is_empty());
    }
    let submit_out = feature.on_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &agent_host,
    );
    assert!(submit_out.handled);
    assert_eq!(
        submit_out.effects,
        vec![HostEffect::QueueAction(AppAction::SubmitSideQuestion {
            thread_id: Some("thread-1".to_string()),
            question_id: "sq-2".to_string(),
            prompt: "next".to_string(),
            context_mode: SideQuestionContextMode::Ask,
            acp_session_id: Some("acp-42".to_string()),
        })]
    );
    assert_eq!(feature.modal().unwrap().question_id, "sq-2");
    assert!(feature.modal().unwrap().input.buffer.is_empty());
}

#[test]
fn streaming_blocks_second_submit_until_completed() {
    let theme = ThemePalette::default();
    let keymap = Keymap::default();
    let host = test_host_view(&theme, &keymap);

    let mut feature = SideQuestionFeature::new();
    let first = feature.open(SideQuestionContextMode::Btw, Some("first"), &host);
    assert_eq!(first.len(), 1);
    assert!(feature.modal().unwrap().streaming);

    assert!(feature
        .submit_prompt("blocked while streaming".to_string())
        .is_empty());
    feature.modal_mut().unwrap().input.set_text("typed");
    let enter_while_streaming =
        feature.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE), &host);
    assert!(enter_while_streaming.handled);
    assert!(enter_while_streaming.effects.is_empty());
    assert_eq!(feature.modal().unwrap().input.buffer, "typed");

    assert!(feature.modal_mut().unwrap().apply_completed(
        "sq-1",
        "acp-9".to_string(),
        "done".to_string(),
        SideQuestionContextMode::Btw,
    ));
    assert!(!feature.modal().unwrap().streaming);

    let enter_after_completed =
        feature.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE), &host);
    assert_eq!(
        enter_after_completed.effects,
        vec![HostEffect::QueueAction(AppAction::SubmitSideQuestion {
            thread_id: Some("thread-1".to_string()),
            question_id: "sq-2".to_string(),
            prompt: "typed".to_string(),
            context_mode: SideQuestionContextMode::Btw,
            acp_session_id: Some("acp-9".to_string()),
        })]
    );
}

#[test]
fn selection_aware_esc_ctrl_c_and_copy_fallbacks() {
    let theme = ThemePalette::default();
    let keymap = Keymap::default();
    let mut feature = SideQuestionFeature::new();

    let base_host = test_host_view(&theme, &keymap);
    feature.open(SideQuestionContextMode::Btw, None, &base_host);

    let mut sel_host = test_host_view(&theme, &keymap);
    sel_host.has_pane_selection = true;
    sel_host.has_copyable_selection = true;

    let esc_with_sel = feature.on_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE), &sel_host);
    assert_eq!(esc_with_sel.effects, vec![HostEffect::ClearPaneSelection]);
    assert!(feature.is_active());

    let esc_no_sel = feature.on_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE), &base_host);
    assert_eq!(esc_no_sel.effects, vec![HostEffect::CloseSelf]);
    assert!(!feature.is_active());

    feature.open(SideQuestionContextMode::Btw, None, &base_host);
    let ctrl_c_with_sel = feature.on_key(
        KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
        &sel_host,
    );
    assert_eq!(
        ctrl_c_with_sel.effects,
        vec![HostEffect::CopyActiveSelection]
    );

    let ctrl_c_no_sel = feature.on_key(
        KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
        &base_host,
    );
    assert_eq!(ctrl_c_no_sel.effects, vec![HostEffect::CloseSelf]);
    assert!(!feature.is_active());

    feature.open(SideQuestionContextMode::Btw, None, &base_host);

    let ctrl_y_no_answer = feature.on_key(
        KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL),
        &base_host,
    );
    assert_eq!(
        ctrl_y_no_answer.effects,
        vec![HostEffect::ShowNotice {
            kind: NoticeKind::Info,
            message: "No answer to copy yet".to_string(),
            detail: None,
        }]
    );

    let alt_c_with_sel = feature.on_key(
        KeyEvent::new(KeyCode::Char('c'), KeyModifiers::ALT),
        &sel_host,
    );
    assert_eq!(
        alt_c_with_sel.effects,
        vec![HostEffect::CopyActiveSelection]
    );

    feature
        .modal_mut()
        .unwrap()
        .exchanges
        .push(SideQuestionExchange {
            question: "q".to_string(),
            answer: "  latest answer  ".to_string(),
            thought: String::new(),
            error: None,
        });

    for key in [
        KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL),
        KeyEvent::new(KeyCode::Char('c'), KeyModifiers::ALT),
        KeyEvent::new(
            KeyCode::Char('C'),
            KeyModifiers::CONTROL | KeyModifiers::SHIFT,
        ),
    ] {
        let out = feature.on_key(key, &base_host);
        assert_eq!(
            out.effects,
            vec![HostEffect::CopyText {
                label: "side-question answer",
                text: "latest answer".to_string(),
            }]
        );
    }

    let paste_out = feature.on_key(
        KeyEvent::new(KeyCode::Char('v'), KeyModifiers::CONTROL),
        &base_host,
    );
    assert_eq!(paste_out.effects, vec![HostEffect::PasteFromClipboard]);
}

#[test]
fn close_emits_close_side_question_only_when_session_or_activity_exists() {
    let theme = ThemePalette::default();
    let keymap = Keymap::default();
    let host = test_host_view(&theme, &keymap);

    let mut feature = SideQuestionFeature::new();
    feature.open(SideQuestionContextMode::Btw, None, &host);
    assert!(feature.close().is_empty());
    assert!(!feature.is_active());

    feature.open(SideQuestionContextMode::Btw, Some("active"), &host);
    let close_streaming = feature.close();
    assert_eq!(
        close_streaming,
        vec![HostEffect::QueueAction(AppAction::CloseSideQuestion {
            thread_id: Some("thread-1".to_string()),
            acp_session_id: "sq-2".to_string(),
        })]
    );

    feature.open(SideQuestionContextMode::Ask, None, &host);
    feature.modal_mut().unwrap().acp_session_id = Some("acp-session-7".to_string());
    let close_session = feature.close();
    assert_eq!(
        close_session,
        vec![HostEffect::QueueAction(AppAction::CloseSideQuestion {
            thread_id: Some("thread-1".to_string()),
            acp_session_id: "acp-session-7".to_string(),
        })]
    );
}

#[test]
fn scroll_keys_mouse_and_render_update_scroll_offset_and_auto_follow() {
    let theme = ThemePalette::default();
    let keymap = Keymap::default();
    let host = test_host_view(&theme, &keymap);

    let mut feature = SideQuestionFeature::new();
    feature.open(SideQuestionContextMode::Btw, None, &host);
    let long_answer = (1..=40)
        .map(|i| format!("Line {i}"))
        .collect::<Vec<_>>()
        .join("\n\n");
    feature
        .modal_mut()
        .unwrap()
        .exchanges
        .push(SideQuestionExchange {
            question: "Scroll test".to_string(),
            answer: long_answer,
            thought: String::new(),
            error: None,
        });

    let max_scroll = crate::render::side_question_modal::side_question_max_scroll(
        host.last_frame_area.unwrap(),
        feature.modal().unwrap(),
        host.theme,
    );
    assert!(max_scroll > 10);
    assert!(feature.modal().unwrap().auto_follow);

    feature.on_key(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE), &host);
    assert!(!feature.modal().unwrap().auto_follow);
    assert_eq!(feature.modal().unwrap().scroll_offset, max_scroll - 1);

    feature.on_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE), &host);
    assert!(feature.modal().unwrap().auto_follow);
    assert_eq!(feature.modal().unwrap().scroll_offset, max_scroll);

    feature.on_key(KeyEvent::new(KeyCode::PageUp, KeyModifiers::NONE), &host);
    assert!(!feature.modal().unwrap().auto_follow);
    assert_eq!(feature.modal().unwrap().scroll_offset, max_scroll - 8);

    feature.on_key(KeyEvent::new(KeyCode::PageDown, KeyModifiers::NONE), &host);
    assert!(feature.modal().unwrap().auto_follow);
    assert_eq!(feature.modal().unwrap().scroll_offset, max_scroll);

    feature.on_key(KeyEvent::new(KeyCode::Home, KeyModifiers::NONE), &host);
    assert!(!feature.modal().unwrap().auto_follow);
    assert_eq!(feature.modal().unwrap().scroll_offset, 0);

    feature.on_key(KeyEvent::new(KeyCode::End, KeyModifiers::NONE), &host);
    assert!(feature.modal().unwrap().auto_follow);

    let scroll_up_mouse = feature.on_mouse(
        MouseEvent {
            kind: MouseEventKind::ScrollUp,
            column: 20,
            row: 10,
            modifiers: KeyModifiers::NONE,
        },
        &host,
    );
    assert!(scroll_up_mouse.handled);
    assert!(!feature.modal().unwrap().auto_follow);
    assert_eq!(feature.modal().unwrap().scroll_offset, max_scroll - 3);

    let backend = TestBackend::new(80, 24);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|f| {
            let area = f.area();
            feature.render(f, area, &host);
        })
        .unwrap();

    let outside_click = feature.on_mouse(
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 0,
            row: 0,
            modifiers: KeyModifiers::NONE,
        },
        &host,
    );
    assert_eq!(outside_click.effects[0], HostEffect::CloseSelf);
    assert!(matches!(
        outside_click.effects.get(1),
        Some(HostEffect::QueueAction(AppAction::CloseSideQuestion { .. }))
    ));
    assert!(!feature.is_active());
}
