use std::io;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant};

use grein_tui::engine_port::TuiEngineEvent;
use tokio::sync::mpsc;

use super::tui_to_engine::{to_io, EngineClientPort};
use crate::engine::{EngineError, GreinEngine};

const SUPPRESS_TTL: Duration = Duration::from_secs(5);

pub(super) fn error_matches_sync(err_msg: &str, event_msg: &str) -> bool {
    !event_msg.is_empty() && (err_msg == event_msg || err_msg.ends_with(event_msg))
}

#[derive(Default)]
pub(super) struct TurnErrorDedup {
    pub(super) in_flight_turns: Arc<AtomicUsize>,
    buffered_sync_errors: Arc<StdMutex<Vec<String>>>,
    pub(super) suppressed_sync_errors: Arc<StdMutex<Vec<(String, Instant)>>>,
}

impl TurnErrorDedup {
    pub(super) fn acquire_guard<'a>(
        &'a self,
        events_tx: &'a mpsc::UnboundedSender<TuiEngineEvent>,
    ) -> InFlightTurnGuard<'a> {
        InFlightTurnGuard::acquire(&self.in_flight_turns, &self.buffered_sync_errors, events_tx)
    }

    pub(super) fn record_sync_error(&self, err_msg: String) {
        let consumed_from_buffer = {
            let mut buf = self
                .buffered_sync_errors
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            if let Some(pos) = buf.iter().position(|m| error_matches_sync(&err_msg, m)) {
                buf.remove(pos);
                true
            } else {
                false
            }
        };
        if !consumed_from_buffer {
            let mut sup = self
                .suppressed_sync_errors
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            sup.push((err_msg, Instant::now()));
        }
    }

    /// Returns `true` if the live-stream error event should be suppressed or buffered.
    pub(super) fn intercept_stream_error(&self, message: &str) -> bool {
        let is_suppressed = {
            let mut sup = self
                .suppressed_sync_errors
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            let now = Instant::now();
            sup.retain(|(_, ts)| now.duration_since(*ts) < SUPPRESS_TTL);
            if let Some(pos) = sup
                .iter()
                .position(|(err_msg, _)| error_matches_sync(err_msg, message))
            {
                sup.remove(pos);
                true
            } else {
                false
            }
        };
        if is_suppressed {
            return true;
        }
        if self.in_flight_turns.load(Ordering::SeqCst) > 0 {
            let mut buf = self
                .buffered_sync_errors
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            buf.push(message.to_string());
            return true;
        }
        false
    }
}

pub(super) struct InFlightTurnGuard<'a> {
    in_flight_turns: &'a AtomicUsize,
    buffered_sync_errors: &'a StdMutex<Vec<String>>,
    events_tx: &'a mpsc::UnboundedSender<TuiEngineEvent>,
}

impl<'a> InFlightTurnGuard<'a> {
    fn acquire(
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

pub(super) async fn dispatch_turn_via_guard<E, F, Fut>(
    port: &EngineClientPort<E>,
    has_live_stream: &AtomicBool,
    thread_id: &str,
    op: F,
) -> io::Result<()>
where
    E: GreinEngine,
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = Result<(), EngineError>>,
{
    if has_live_stream.load(Ordering::SeqCst) {
        let guard = port.turn_dedup.acquire_guard(&port.events_tx);
        let res = op().await;
        if let Err(ref err) = res {
            port.turn_dedup.record_sync_error(err.to_string());
        }
        drop(guard);
        res.map_err(to_io)?;
        return Ok(());
    }

    port.emit(TuiEngineEvent::ThreadStatusChanged {
        thread_id: thread_id.to_string(),
        status: "streaming".to_string(),
    });
    op().await.map_err(to_io)?;
    if let Some(last) = port
        .client
        .get_thread_transcript(thread_id)
        .await
        .map_err(to_io)?
        .pop()
    {
        if !last.role.eq_ignore_ascii_case("user") {
            port.emit(TuiEngineEvent::StreamChunk {
                thread_id: thread_id.to_string(),
                content: last.content,
            });
        }
    }
    port.emit(TuiEngineEvent::TurnCompleted {
        thread_id: thread_id.to_string(),
        billed_tokens: None,
    });
    port.emit(TuiEngineEvent::ThreadStatusChanged {
        thread_id: thread_id.to_string(),
        status: "idle".to_string(),
    });
    Ok(())
}
