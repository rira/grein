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
        app.status_notice.as_deref(),
        Some("Background server disconnected — reconnecting...")
    );

    apply_engine_event(&mut app, TuiEngineEvent::DaemonReconnected);
    assert_eq!(app.daemon_disconnected, None);
    assert_eq!(
        app.status_notice.as_deref(),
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
        active_thread_id: "r1".to_string(),
        last_autocomplete_cwd: Some("/tmp/old".to_string()),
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
    assert_eq!(app.last_autocomplete_cwd.as_deref(), Some("/tmp/new"));
    assert_eq!(
        app.pending_actions.pop_back(),
        Some(AppAction::FetchAutocompleteContext {
            cwd: Some("/tmp/new".to_string()),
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
    use crate::app::{AgentPickerModal, PendingProfileEnterConfirm, PendingThreadDelete, ThreadItem};
    let mut app = App {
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
        pending_profile_enter: Some(PendingProfileEnterConfirm {
            target_thread_id: "t2".to_string(),
            target_profile: "prod".to_string(),
            badge: "PROD".to_string(),
            badge_tone: None,
            enter_write: true,
        }),
        pending_thread_delete: Some(PendingThreadDelete {
            thread_id: "t2".to_string(),
            title: "Gone".to_string(),
        }),
        agent_picker: Some(AgentPickerModal {
            selected_idx: 0,
            target_thread_id: "t2".to_string(),
        }),
        ..Default::default()
    };

    apply_engine_event(
        &mut app,
        TuiEngineEvent::ThreadDeleted {
            thread_id: "t2".to_string(),
            next_active_thread_id: "t1".to_string(),
        },
    );
    assert!(app.pending_profile_enter.is_none());
    assert!(app.pending_thread_delete.is_none());
    assert!(app.agent_picker.is_none());
}
