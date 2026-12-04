use std::io;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex as StdMutex;

use grein_core::port::dto::ContextUsage;
use grein_tui::engine_port::TuiEngineEvent;
use tokio::sync::mpsc;

use super::tui_to_engine::{is_unsupported_engine_error, to_io, EngineClientPort};
use crate::engine::{GreinEngine, ImageAttachment};

pub(super) struct InFlightTurnGuard<'a> {
    in_flight_turns: &'a AtomicUsize,
    buffered_sync_errors: &'a StdMutex<Vec<String>>,
    events_tx: &'a mpsc::UnboundedSender<TuiEngineEvent>,
}

impl<'a> InFlightTurnGuard<'a> {
    pub(super) fn acquire(
        in_flight_turns: &'a AtomicUsize,
        buffered_sync_errors: &'a StdMutex<Vec<String>>,
        events_tx: &'a mpsc::UnboundedSender<TuiEngineEvent>,
    ) -> Self {
        in_flight_turns.fetch_add(1, Ordering::SeqCst);
        Self {
            in_flight_turns,
            buffered_sync_errors,
            events_tx,
        }
    }
}

impl Drop for InFlightTurnGuard<'_> {
    fn drop(&mut self) {
        let remaining = self.in_flight_turns.fetch_sub(1, Ordering::SeqCst) - 1;
        if remaining == 0 {
            let leftover: Vec<String> = {
                let mut buf = self
                    .buffered_sync_errors
                    .lock()
                    .unwrap_or_else(|p| p.into_inner());
                std::mem::take(&mut *buf)
            };
            for msg in leftover {
                let _ = self.events_tx.send(TuiEngineEvent::Error { message: msg });
            }
        }
    }
}

impl<E> EngineClientPort<E> {
    pub fn with_initial_active_thread_id(self, thread_id: Option<String>) -> Self {
        if let Ok(mut guard) = self.initial_active_thread_id.lock() {
            *guard = thread_id;
        }
        self
    }

    pub(super) fn take_initial_active_thread_id(&self) -> Option<String> {
        self.initial_active_thread_id
            .lock()
            .ok()
            .and_then(|mut g| g.take())
    }

    pub fn with_initial_cwd(self, cwd: Option<String>) -> Self {
        if let Ok(mut guard) = self.initial_cwd.lock() {
            *guard = cwd
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
        }
        self
    }

    pub(super) fn get_initial_cwd(&self) -> Option<String> {
        self.initial_cwd.lock().ok().and_then(|g| g.clone())
    }
}

impl<E: GreinEngine> EngineClientPort<E> {
    pub async fn reset_thread_session(&self, thread_id: &str) -> io::Result<()> {
        self.client
            .reset_thread_session(thread_id)
            .await
            .map_err(|err| {
                if is_unsupported_engine_error(&err) {
                    io::Error::new(io::ErrorKind::Unsupported, err.to_string())
                } else {
                    to_io(err)
                }
            })?;
        if !self.has_live_stream.load(Ordering::SeqCst) {
            self.emit(TuiEngineEvent::PlanUpdated {
                thread_id: thread_id.to_string(),
                entries: Vec::new(),
            });
            self.emit(TuiEngineEvent::ContextUsageUpdated {
                thread_id: thread_id.to_string(),
                usage: ContextUsage::new(0, 0),
            });
            self.emit(TuiEngineEvent::AgentMetaUpdated {
                thread_id: thread_id.to_string(),
                model: None,
                mode: None,
                effort: None,
            });
            self.emit(TuiEngineEvent::AgentConfigUpdated {
                thread_id: thread_id.to_string(),
                config_options: Vec::new(),
            });
            self.emit(TuiEngineEvent::AgentCommandsUpdated {
                thread_id: thread_id.to_string(),
                commands: Vec::new(),
            });
            self.emit(TuiEngineEvent::ThreadStatusChanged {
                thread_id: thread_id.to_string(),
                status: "idle".to_string(),
            });
            let _ = self.fetch_and_emit_thread_metadata().await;
        }
        Ok(())
    }

    pub async fn set_thread_cwd(&self, thread_id: &str, cwd: &str) -> io::Result<String> {
        let resolved = self
            .client
            .set_thread_cwd(thread_id, cwd)
            .await
            .map_err(|err| {
                if is_unsupported_engine_error(&err) {
                    io::Error::new(io::ErrorKind::Unsupported, err.to_string())
                } else {
                    to_io(err)
                }
            })?;
        if !self.has_live_stream.load(Ordering::SeqCst) {
            let _ = self.fetch_and_emit_thread_metadata().await;
        }
        Ok(resolved)
    }

    pub async fn send_turn_with_attachments(
        &self,
        thread_id: &str,
        prompt: &str,
        attachments: &[ImageAttachment],
    ) -> io::Result<()> {
        self.dispatch_turn_via_guard(thread_id, || async {
            self.client
                .send_turn_with_attachments(thread_id, prompt, attachments)
                .await
        })
        .await
    }
}
