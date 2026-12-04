use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use grein_core::port::dto::EngineStreamEvent;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::UnixStream;
use tokio::sync::mpsc;

use super::types::EngineError;

const DEFAULT_INITIAL_BACKOFF: Duration = Duration::from_millis(50);
const DEFAULT_MAX_BACKOFF: Duration = Duration::from_millis(500);
const DEFAULT_MAX_ELAPSED: Duration = Duration::from_secs(15);
const DEDICATED_TRANSIENT_RETRIES: usize = 2;
const DEDICATED_RETRY_DELAY: Duration = Duration::from_millis(50);

/// Exponential backoff schedule for daemon socket reconnection.
pub(super) struct ReconnectBackoff {
    initial: Duration,
    max: Duration,
    max_elapsed: Duration,
    current: Duration,
    started_at: Instant,
}

impl ReconnectBackoff {
    pub(super) fn new(initial: Duration, max: Duration, max_elapsed: Duration) -> Self {
        Self {
            initial,
            max,
            max_elapsed,
            current: initial,
            started_at: Instant::now(),
        }
    }

    pub(super) fn default_daemon() -> Self {
        Self::new(
            DEFAULT_INITIAL_BACKOFF,
            DEFAULT_MAX_BACKOFF,
            DEFAULT_MAX_ELAPSED,
        )
    }

    pub(super) fn next_delay(&mut self) -> Option<Duration> {
        let elapsed = self.started_at.elapsed();
        if elapsed >= self.max_elapsed {
            return None;
        }
        let remaining = self.max_elapsed.saturating_sub(elapsed);
        let delay = self.current.min(remaining);
        self.current = self.current.saturating_mul(2).min(self.max);
        Some(delay)
    }

    pub(super) fn reset(&mut self) {
        self.current = self.initial;
        self.started_at = Instant::now();
    }
}

pub(super) fn is_idempotent_rpc(method: &str) -> bool {
    matches!(
        method,
        "session.ping"
            | "session.ensure_main_thread"
            | "session.list_threads"
            | "session.get_transcript"
            | "session.thread_metadata"
            | "session.agent_metadata"
            | "session.agent_options"
            | "session.list_agent_providers"
            | "list_agent_providers"
            | "session.list_worktrees"
            | "list_worktrees"
            | "session.worktree_diff_preview"
            | "worktree_diff_preview"
            | "session.list_recent_prompts"
            | "list_recent_prompts"
            | "session.list_workspace_files"
            | "list_workspace_files"
            | "session.pty_snapshot"
            | "pty_snapshot"
            | "session.focus_workspace"
            | "focus_workspace"
    )
}

pub(super) fn is_transient_connect_error(err: &std::io::Error) -> bool {
    matches!(
        err.kind(),
        ErrorKind::ConnectionRefused
            | ErrorKind::NotFound
            | ErrorKind::TimedOut
            | ErrorKind::Interrupted
    )
}

pub(super) fn is_stale_socket_io_error(err: &std::io::Error) -> bool {
    matches!(
        err.kind(),
        ErrorKind::BrokenPipe
            | ErrorKind::ConnectionReset
            | ErrorKind::ConnectionAborted
            | ErrorKind::UnexpectedEof
            | ErrorKind::NotConnected
    )
}

pub(super) async fn connect_dedicated_with_retry(
    socket_path: &Path,
) -> Result<UnixStream, EngineError> {
    let mut attempt = 0usize;
    loop {
        match UnixStream::connect(socket_path).await {
            Ok(stream) => return Ok(stream),
            Err(err)
                if attempt < DEDICATED_TRANSIENT_RETRIES && is_transient_connect_error(&err) =>
            {
                attempt += 1;
                tokio::time::sleep(DEDICATED_RETRY_DELAY).await;
            }
            Err(err) => return Err(EngineError::Transport(err.to_string())),
        }
    }
}

pub(super) async fn connect_event_stream(
    socket_path: &Path,
) -> Result<Option<(BufReader<OwnedReadHalf>, OwnedWriteHalf)>, EngineError> {
    let stream = UnixStream::connect(socket_path)
        .await
        .map_err(|e| EngineError::Transport(e.to_string()))?;
    let (read, mut writer) = stream.into_split();
    let req = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "session.subscribe_events",
        "params": {}
    });
    writer
        .write_all(format!("{req}\n").as_bytes())
        .await
        .map_err(|e| EngineError::Transport(e.to_string()))?;
    writer
        .flush()
        .await
        .map_err(|e| EngineError::Transport(e.to_string()))?;

    let mut reader = BufReader::new(read);
    let mut ack = String::new();
    let n = reader
        .read_line(&mut ack)
        .await
        .map_err(|e| EngineError::Transport(e.to_string()))?;
    if n == 0 {
        return Ok(None);
    }
    let ack_val: Value =
        serde_json::from_str(ack.trim()).map_err(|e| EngineError::Protocol(e.to_string()))?;
    if ack_val.get("error").is_some() {
        return Ok(None);
    }

    Ok(Some((reader, writer)))
}

pub(super) fn spawn_event_stream_with_reconnect(
    socket_path: PathBuf,
    mut reader: BufReader<OwnedReadHalf>,
    mut writer: OwnedWriteHalf,
) -> mpsc::UnboundedReceiver<EngineStreamEvent> {
    let (tx, rx) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        let mut backoff = ReconnectBackoff::default_daemon();
        let mut line = String::new();

        loop {
            let _keep_writer = &writer;
            let disconnect_reason = loop {
                line.clear();
                match reader.read_line(&mut line).await {
                    Ok(0) => break "daemon closed event stream".to_string(),
                    Err(err) => break format!("event stream read error: {err}"),
                    Ok(_) => {
                        let trimmed = line.trim();
                        if trimmed.is_empty() {
                            continue;
                        }
                        if let Ok(event) = serde_json::from_str::<EngineStreamEvent>(trimmed) {
                            if tx.send(event).is_err() {
                                return;
                            }
                        }
                    }
                }
            };

            if tx.is_closed() {
                return;
            }
            if tx
                .send(EngineStreamEvent::DaemonDisconnected {
                    reason: disconnect_reason,
                })
                .is_err()
            {
                return;
            }

            backoff.reset();
            loop {
                if tx.is_closed() {
                    return;
                }
                let Some(delay) = backoff.next_delay() else {
                    return;
                };
                tokio::select! {
                    _ = tx.closed() => return,
                    _ = tokio::time::sleep(delay) => {}
                }
                if let Ok(Some((new_reader, new_writer))) = connect_event_stream(&socket_path).await
                {
                    if tx.send(EngineStreamEvent::DaemonReconnected).is_err() {
                        return;
                    }
                    reader = new_reader;
                    writer = new_writer;
                    break;
                }
            }
        }
    });
    rx
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_exponential_schedule_caps_at_500ms_and_respects_budget() {
        let mut b = ReconnectBackoff::new(
            Duration::from_millis(50),
            Duration::from_millis(500),
            Duration::from_secs(15),
        );
        let expected = [50, 100, 200, 400, 500, 500];
        for ms in expected {
            assert_eq!(b.next_delay(), Some(Duration::from_millis(ms)));
        }

        let mut exhausted = ReconnectBackoff::new(
            Duration::from_millis(50),
            Duration::from_millis(500),
            Duration::ZERO,
        );
        assert_eq!(exhausted.next_delay(), None);
    }

    #[test]
    fn idempotency_excludes_mutating_turn_and_creation_rpcs() {
        assert!(is_idempotent_rpc("session.ping"));
        assert!(is_idempotent_rpc("session.list_threads"));
        assert!(is_idempotent_rpc("session.focus_workspace"));
        assert!(!is_idempotent_rpc("session.send_turn"));
        assert!(!is_idempotent_rpc("session.send_thread_turn"));
        assert!(!is_idempotent_rpc("session.create_root_thread"));
        assert!(!is_idempotent_rpc("session.fork_thread"));
        assert!(!is_idempotent_rpc("session.shell"));
    }
}
