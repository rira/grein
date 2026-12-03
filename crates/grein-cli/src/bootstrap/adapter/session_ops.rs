use std::io;
use std::sync::atomic::Ordering;

use grein_core::port::dto::ContextUsage;
use grein_tui::engine_port::TuiEngineEvent;

use super::tui_to_engine::{is_unsupported_engine_error, to_io, EngineClientPort};
use crate::engine::{GreinEngine, ImageAttachment};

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
