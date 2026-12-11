use super::*;
use crate::app::AppAction;

#[test]
fn engine_events_handle_daemon_disconnected_and_reconnected() {
    let mut app = App::default();
    apply_engine_event(
        &mut app,
        TuiEngineEvent::DaemonDisconnected {
            reason: "socket closed".to_string(),
        },
    );
    assert_eq!(app.daemon_disconnected.as_deref(), Some("socket closed"));
    assert_eq!(
        app.interaction.status_notice.as_deref(),
        Some("Background server disconnected (socket closed) — reconnecting...")
    );

    apply_engine_event(&mut app, TuiEngineEvent::DaemonReconnected);
    assert_eq!(app.daemon_disconnected, None);
    assert_eq!(
        app.interaction.status_notice.as_deref(),
        Some("Reconnected to background server")
    );
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::HydrateSession)
    );
}

#[test]
fn thread_metadata_updated_refreshes_autocomplete_when_active_agent_cwd_changes() {
    let mut app = App {
        thread_store: crate::app::ThreadStore {
            active_thread_id: "r1".to_string(),
            ..Default::default()
        },
        composer: crate::app::ComposerState {
            last_autocomplete_cwd: Some("/tmp/old".to_string()),
            ..Default::default()
        },
        ..Default::default()
    };
    apply_engine_event(
        &mut app,
        TuiEngineEvent::ThreadMetadataUpdated {
            meta: vec![ThreadMeta {
                thread_id: "r1".to_string(),
                kind: grein_core::ThreadKind::Agent,
                cwd: Some("/tmp/new".to_string()),
                ..ThreadMeta::default()
            }],
        },
    );
    assert_eq!(app.composer.last_autocomplete_cwd.as_deref(), Some("/tmp/new"));
    assert_eq!(
        app.pending_actions.pop_back(),
        Some(AppAction::FetchAutocompleteContext {
            cwd: Some("/tmp/new".to_string()),
            generation: 1,
        })
    );

    apply_engine_event(
        &mut app,
        TuiEngineEvent::ThreadMetadataUpdated {
            meta: vec![ThreadMeta {
                thread_id: "r1".to_string(),
                kind: grein_core::ThreadKind::Agent,
                cwd: Some("/tmp/new".to_string()),
                ..ThreadMeta::default()
            }],
        },
    );
    assert!(app.pending_actions.is_empty());
}

#[test]
fn thread_deleted_clears_matching_pending_modals_and_agent_picker() {
    use crate::app::{
        AgentPickerModal, OverlayModal, PendingProfileEnterConfirm, PendingThreadDelete, ThreadItem,
        ThreadStore,
    };
    let mut app = App {
        thread_store: ThreadStore {
            active_thread_id: "t1".to_string(),
            threads: vec![
                ThreadItem {
                    id: "t1".to_string(),
                    title: "Keep".to_string(),
                    custom_name: None,
                    anchors: Vec::new(),
                },
                ThreadItem {
                    id: "t2".to_string(),
                    title: "Gone".to_string(),
                    custom_name: None,
                    anchors: Vec::new(),
                },
            ],
            ..Default::default()
        },
        ..Default::default()
    };
    app.modals.set_profile_enter(PendingProfileEnterConfirm {
        target_thread_id: "t2".to_string(),
        target_profile: "prod".to_string(),
        badge: "PROD".to_string(),
        badge_tone: None,
        enter_write: true,
    });
    app.modals.set_thread_delete(PendingThreadDelete {
        thread_id: "t2".to_string(),
        title: "Gone".to_string(),
    });
    app.modals.active = Some(OverlayModal::AgentPicker(AgentPickerModal {
        selected_idx: 0,
        target_thread_id: "t2".to_string(),
    }));

    apply_engine_event(
        &mut app,
        TuiEngineEvent::ThreadDeleted {
            thread_id: "t2".to_string(),
            next_active_thread_id: "t1".to_string(),
        },
    );
    assert!(app.modals.profile_enter().is_none());
    assert!(app.modals.thread_delete().is_none());
    assert!(app.agent_picker().is_none());
}

fn sample_cache_key(thread_id: &str) -> crate::app::TranscriptCacheKey {
    crate::app::TranscriptCacheKey {
        thread_id: thread_id.to_string(),
        inner_width: 80,
        truecolor: true,
        theme_fp: 1,
        content_fp: 2,
        content_len: 3,
        use_blocks: false,
        blocks_count: 0,
        show_turn_receipts: true,
        running_tool_elapsed_sec: None,
    }
}

#[test]
fn apply_hydrated_session_clears_modals_permissions_selection_snapshot_and_reverts_theme_preview() {
    use crate::app::{OverlayModal, PendingPermission, RenamePromptState, ThreadItem, ThreadStore, UrgentModal};
    use crate::render::SettingsModalHitMap;
    use crate::engine_port::{HydratedSession, HydratedThread, PtyScreenSnapshot};
    use crate::selection::{PaneSelection, SelectionPane};
    use crate::theme::{SettingsModalTab, ThemePreset};

    let mut app = App {
        thread_store: ThreadStore {
            active_thread_id: "t1".to_string(),
            threads: vec![ThreadItem {
                id: "t1".to_string(),
                title: "Keep".to_string(),
                custom_name: None,
                anchors: Vec::new(),
            }],
            ..Default::default()
        },
        ..Default::default()
    };

    app.open_theme_picker_on_tab(SettingsModalTab::Themes);
    // Preview another theme without confirming
    app.ui_prefs.theme_preset = ThemePreset::CatppuccinLatte;
    app.recompute_theme_palette();
    app.interaction.settings_modal_hit_map = Some(SettingsModalHitMap {
        popup_area: ratatui::layout::Rect::default(),
        prev_tab_rect: ratatui::layout::Rect::default(),
        next_tab_rect: ratatui::layout::Rect::default(),
        tab_rects: [
            (SettingsModalTab::Themes, ratatui::layout::Rect::default()),
            (SettingsModalTab::Colors, ratatui::layout::Rect::default()),
            (SettingsModalTab::Settings, ratatui::layout::Rect::default()),
        ],
        list_area: ratatui::layout::Rect::default(),
        scroll_offset: 0,
        item_count: 0,
    });
    app.modals
        .urgent_queue
        .push_back(UrgentModal::Permission(PendingPermission::simple("req-1", "allow?")));
    app.interaction.pane_selection = Some(PaneSelection {
        pane: SelectionPane::Transcript,
        thread_id: Some("t1".to_string()),
        anchor: (0, 0),
        focus: (0, 2),
        dragging: false,
        drag_moved: true,
        press_pos: None,
        cell_cols: None,
        selected_text: Some("hi".to_string()),
    });
    app.interaction.frozen_pty_snapshot = Some(("t1".to_string(), PtyScreenSnapshot::default()));
    app.interaction.rename_prompt = Some(RenamePromptState {
        thread_id: "t1".to_string(),
        buffer: "new".to_string(),
        cursor: 3,
    });
    app.render_cache
        .insert_base(sample_cache_key("t1"), Vec::new(), Vec::new());

    apply_hydrated_session(
        &mut app,
        &HydratedSession {
            active_thread_id: "t1".to_string(),
            threads: vec![HydratedThread {
                id: "t1".to_string(),
                title: "Keep".to_string(),
                ..HydratedThread::default()
            }],
        },
    );

    assert!(app.modals.urgent_queue.is_empty(), "hydration must clear urgent permissions");
    assert!(app.modals.active.is_none());
    assert!(app.interaction.settings_modal_hit_map.is_none());
    assert!(app.interaction.pane_selection.is_none());
    assert!(app.interaction.frozen_pty_snapshot.is_none());
    assert!(app.interaction.rename_prompt.is_none());
    assert_eq!(app.ui_prefs.theme_preset, ThemePreset::TokyoNight);
    assert!(app.render_cache.get_base(&sample_cache_key("t1")).is_none());

    // QuickSwitcher & Help overlays are also cleared on hydration
    app.open_quick_switcher();
    assert!(matches!(app.modals.active, Some(OverlayModal::QuickSwitcher(_))));
    apply_hydrated_session(
        &mut app,
        &HydratedSession {
            active_thread_id: "t1".to_string(),
            threads: vec![HydratedThread {
                id: "t1".to_string(),
                title: "Keep".to_string(),
                ..HydratedThread::default()
            }],
        },
    );
    assert!(app.modals.active.is_none());

    app.open_help_modal();
    assert!(app.modals.is_help_active());
    apply_hydrated_session(
        &mut app,
        &HydratedSession {
            active_thread_id: "t1".to_string(),
            threads: vec![HydratedThread {
                id: "t1".to_string(),
                title: "Keep".to_string(),
                ..HydratedThread::default()
            }],
        },
    );
    assert!(app.modals.active.is_none());
}

#[test]
fn thread_deleted_clears_permissions_rename_prompt_quick_switcher_render_cache_and_unread() {
    use crate::app::{PendingPermission, RenamePromptState, ThreadItem, ThreadStore, UrgentModal};
    use crate::selection::{PaneSelection, SelectionPane};

    let mut app = App {
        thread_store: ThreadStore {
            active_thread_id: "t1".to_string(),
            threads: vec![
                ThreadItem {
                    id: "t1".to_string(),
                    title: "Keep".to_string(),
                    custom_name: None,
                    anchors: Vec::new(),
                },
                ThreadItem {
                    id: "t2".to_string(),
                    title: "Gone".to_string(),
                    custom_name: None,
                    anchors: Vec::new(),
                },
            ],
            ..Default::default()
        },
        ..Default::default()
    };

    let mut perm_t2 = PendingPermission::simple("perm-2", "run?");
    perm_t2.thread_id = Some("t2".to_string());
    let mut perm_t1 = PendingPermission::simple("perm-1", "keep?");
    perm_t1.thread_id = Some("t1".to_string());
    app.modals.urgent_queue.push_back(UrgentModal::Permission(perm_t2));
    app.modals.urgent_queue.push_back(UrgentModal::Permission(perm_t1));

    app.interaction.rename_prompt = Some(RenamePromptState {
        thread_id: "t2".to_string(),
        buffer: "draft".to_string(),
        cursor: 5,
    });
    app.interaction.pane_selection = Some(PaneSelection {
        pane: SelectionPane::Transcript,
        thread_id: Some("t2".to_string()),
        anchor: (0, 0),
        focus: (0, 1),
        dragging: false,
        drag_moved: true,
        press_pos: None,
        cell_cols: None,
        selected_text: Some("x".to_string()),
    });
    app.open_quick_switcher();
    assert_eq!(app.modals.quick_switcher().unwrap().items.len(), 2);
    app.render_cache
        .insert_base(sample_cache_key("t2"), Vec::new(), Vec::new());
    app.dopamine
        .unread_badges
        .insert("t2".to_string(), crate::app::UnreadBadge::Completed);

    apply_engine_event(
        &mut app,
        TuiEngineEvent::ThreadDeleted {
            thread_id: "t2".to_string(),
            next_active_thread_id: "t1".to_string(),
        },
    );

    assert_eq!(app.modals.urgent_queue.len(), 1);
    assert!(matches!(
        app.modals.urgent_queue.front(),
        Some(UrgentModal::Permission(p)) if p.request_id == "perm-1"
    ));
    assert!(app.interaction.rename_prompt.is_none());
    assert!(app.interaction.pane_selection.is_none());
    let qs = app.modals.quick_switcher().unwrap();
    assert_eq!(qs.items.len(), 1);
    assert_eq!(qs.items[0].thread_id, "t1");
    assert!(app.render_cache.get_base(&sample_cache_key("t2")).is_none());
    assert!(!app.dopamine.unread_badges.contains_key("t2"));
}

#[test]
fn execute_clear_command_removes_render_cache_and_unread_badge() {
    use crate::app::{ActiveModal, ThreadItem, ThreadStore};

    let mut app = App {
        thread_store: ThreadStore {
            active_thread_id: "a1".to_string(),
            threads: vec![ThreadItem {
                id: "a1".to_string(),
                title: "Agent".to_string(),
                custom_name: None,
                anchors: Vec::new(),
            }],
            ..Default::default()
        },
        ..Default::default()
    };
    app.render_cache
        .insert_base(sample_cache_key("a1"), Vec::new(), Vec::new());
    app.dopamine
        .unread_badges
        .insert("a1".to_string(), crate::app::UnreadBadge::Completed);

    // Empty transcript clears immediately without confirmation
    app.execute_sidebar_command(":clear");
    assert!(app.render_cache.get_base(&sample_cache_key("a1")).is_none());
    assert!(!app.dopamine.unread_badges.contains_key("a1"));

    // Non-empty transcript routes through PendingActionConfirm before clearing
    app.pending_actions.clear();
    app.thread_store.active_transcript_md = "# User: hello\n\n## Agent (agy)\nhi\n\n".to_string();
    app.render_cache
        .insert_base(sample_cache_key("a1"), Vec::new(), Vec::new());
    app.dopamine
        .unread_badges
        .insert("a1".to_string(), crate::app::UnreadBadge::Completed);
    app.execute_sidebar_command(":clear");
    assert_eq!(app.top_modal(), Some(ActiveModal::ActionConfirm));
    assert!(app.pending_actions.is_empty());
    assert!(app.render_cache.get_base(&sample_cache_key("a1")).is_some());

    app.handle_key_event(crossterm::event::KeyEvent::new(
        crossterm::event::KeyCode::Char('y'),
        crossterm::event::KeyModifiers::NONE,
    ));
    assert_eq!(app.top_modal(), None);
    assert!(app.render_cache.get_base(&sample_cache_key("a1")).is_none());
    assert!(!app.dopamine.unread_badges.contains_key("a1"));
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::ResetThreadSession {
            thread_id: "a1".to_string(),
        })
    );
}
