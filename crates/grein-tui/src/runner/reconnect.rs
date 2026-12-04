use std::sync::Arc;

use tokio::sync::mpsc;

use crate::app::{App, AppAction};
use crate::engine_port::{HydratedSession, ThreadMeta, TuiEngineEvent, TuiEnginePort};

use super::dispatch::RunnerLocalEvent;
use super::engine_events::{apply_engine_event, apply_hydrated_session};

pub fn handle_daemon_disconnected(app: &mut App, reason: String) {
    app.daemon_disconnected = Some(reason);
    app.status_notice = Some("Background server disconnected — reconnecting...".to_string());
}

pub fn handle_daemon_reconnected(app: &mut App) {
    app.daemon_disconnected = None;
    app.pending_actions.push_back(AppAction::HydrateSession);
    app.status_notice = Some("Reconnected to background server".to_string());
}

pub(super) fn dispatch_hydrate_session(
    engine: Arc<dyn TuiEnginePort>,
    local_ev_tx: mpsc::UnboundedSender<RunnerLocalEvent>,
) {
    tokio::spawn(async move {
        match engine.hydrate_session().await {
            Ok(session) => {
                let meta = engine.thread_metadata().await.unwrap_or_default();
                let _ = local_ev_tx.send(RunnerLocalEvent::SessionHydrated { session, meta });
            }
            Err(err) => {
                let _ = local_ev_tx.send(RunnerLocalEvent::StatusNotice(format!(
                    "Reconnect hydration failed: {err}"
                )));
            }
        }
    });
}

pub(super) fn apply_reconnected_session(
    app: &mut App,
    session: &HydratedSession,
    meta: Vec<ThreadMeta>,
) {
    apply_hydrated_session(app, session);
    if !meta.is_empty() {
        apply_engine_event(app, TuiEngineEvent::ThreadMetadataUpdated { meta });
    }
    if app.daemon_disconnected.is_none() {
        app.status_notice = Some("Reconnected to background server".to_string());
    }
    let active = app.active_thread_id.clone();
    app.maybe_request_pty_snapshot(&active);
    let cwd = app.effective_thread_cwd(&active);
    app.pending_actions
        .push_back(AppAction::FetchAutocompleteContext { cwd });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn daemon_disconnected_sets_state_and_notice_and_reconnected_clears_and_queues_hydrate() {
        let mut app = App::default();
        handle_daemon_disconnected(&mut app, "broken pipe".to_string());
        assert_eq!(app.daemon_disconnected.as_deref(), Some("broken pipe"));
        assert_eq!(
            app.status_notice.as_deref(),
            Some("Background server disconnected — reconnecting...")
        );

        handle_daemon_reconnected(&mut app);
        assert_eq!(app.daemon_disconnected, None);
        assert_eq!(
            app.status_notice.as_deref(),
            Some("Reconnected to background server")
        );
        assert_eq!(app.pending_actions.pop_front(), Some(AppAction::HydrateSession));
    }
}
