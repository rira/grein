use ratatui::Frame;

use crate::app::{AppState, OverlayModal, UrgentModal};
use crate::theme::ThemePalette;

use super::agent_picker::render_agent_picker_modal;
use super::help_modal::render_help_modal;
use super::modals::{
    render_action_confirm_modal, render_config_picker_modal, render_quit_confirm_modal,
    render_theme_picker_modal, render_thread_delete_modal, render_worktree_delete_modal,
};
use super::palette_modal;
use super::permission_modal::render_permission_modal;
use super::pin_modal;
use super::profile_modal;
use super::quick_switcher_modal::render_quick_switcher_modal;
use super::race_modal;
use super::session_picker::render_session_picker_modal;
use super::settings_modal::SettingsModalHitMap;
use super::side_question_modal::{self, SideQuestionModalHitMap};

#[allow(clippy::too_many_arguments)]
pub(super) fn render_active_modal_overlay(
    f: &mut Frame,
    state: &AppState,
    theme: &ThemePalette,
    truecolor: bool,
    home_dir: Option<&str>,
    rendered_help_scroll: &mut u16,
    help_max_scroll: &mut u16,
    rendered_permission_scroll: &mut u16,
    permission_max_scroll: &mut u16,
) -> (Option<SettingsModalHitMap>, Option<SideQuestionModalHitMap>) {
    let mut settings_modal_hit_map = None;
    let mut side_question_modal_hit_map = None;
    if let Some(urgent) = state.modals.urgent_queue.front() {
        match urgent {
            UrgentModal::Permission(perm) => {
                let extra_count = state.modals.pending_permission_count().saturating_sub(1);
                let (scroll, max_s) = render_permission_modal(
                    f,
                    f.area(),
                    perm,
                    state,
                    extra_count,
                    state.modals.permission_scroll_offset,
                    theme,
                );
                *rendered_permission_scroll = scroll;
                *permission_max_scroll = max_s;
            }
            UrgentModal::ProfileEnterConfirm(pending) => {
                profile_modal::render_profile_enter_confirm_modal(f, f.area(), pending, theme);
            }
            UrgentModal::WorktreeDelete(pending) => {
                render_worktree_delete_modal(f, f.area(), pending, theme);
            }
            UrgentModal::ThreadDelete(pending) => {
                render_thread_delete_modal(f, f.area(), pending, state, theme);
            }
            UrgentModal::ActionConfirm(pending) => {
                render_action_confirm_modal(f, f.area(), pending, theme);
            }
            UrgentModal::QuitConfirm(pending) => {
                render_quit_confirm_modal(f, f.area(), pending, theme);
            }
        }
    } else if let Some(overlay) = state.modals.active.as_ref() {
        match overlay {
            OverlayModal::Palette(_) => {
                palette_modal::render_palette_modal(f, f.area(), state, theme);
            }
            OverlayModal::Settings(picker) => {
                settings_modal_hit_map =
                    render_theme_picker_modal(f, f.area(), picker, state, theme, truecolor);
            }
            OverlayModal::AgentPicker(picker) => {
                render_agent_picker_modal(f, f.area(), picker, state, theme);
            }
            OverlayModal::ProfilePicker(picker) => {
                profile_modal::render_profile_picker_modal(f, f.area(), picker, state, theme);
            }
            OverlayModal::ConfigPicker(picker) => {
                render_config_picker_modal(f, f.area(), picker, theme);
            }
            OverlayModal::SessionPicker(picker) => {
                render_session_picker_modal(f, f.area(), picker, state, theme, home_dir);
            }
            OverlayModal::QuickSwitcher(modal) => {
                render_quick_switcher_modal(f, f.area(), modal, state, theme);
            }
            OverlayModal::PinSlotPicker(picker) => {
                pin_modal::render_pin_slot_picker_modal(f, f.area(), picker, theme);
            }
            OverlayModal::Help(_) => {
                let (scroll, max_s) = render_help_modal(f, f.area(), state, theme);
                *rendered_help_scroll = scroll;
                *help_max_scroll = max_s;
            }
            OverlayModal::SideQuestion(sq) => {
                side_question_modal_hit_map =
                    side_question_modal::render_side_question_modal(f, f.area(), sq, state, theme);
            }
            OverlayModal::RaceLaunch(race_modal) => {
                race_modal::render_race_launch_modal(f, f.area(), race_modal, state, theme);
            }
        }
    }
    (settings_modal_hit_map, side_question_modal_hit_map)
}
