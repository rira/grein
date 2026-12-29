use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use grein_core::port::dto::EngineStreamEvent;
use serde_json::{json, Value};
use tokio::io::{AsyncWriteExt, BufReader};
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::UnixStream;
use tokio::sync::mpsc;

use super::types::EngineError;

const DEFAULT_INITIAL_BACKOFF: Duration = Duration::from_millis(50);
const DEFAULT_MAX_BACKOFF: Duration = Duration::from_millis(500);
const DEFAULT_MAX_ELAPSED: Duration = Duration::from_secs(30);
const DEDICATED_TRANSIENT_RETRIES: usize = 2;
const DEDICATED_RETRY_DELAY: Duration = Duration::from_millis(50);
const EVENT_STREAM_ATTEMPT_TIMEOUT: Duration = Duration::from_secs(5);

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
            | "session.list_agent_sessions"
            | "list_agent_sessions"
            | "session.list_subagents"
            | "list_subagents"
            | "session.subagent_transcript"
            | "subagent_transcript"
            | "session.execution_spans"
            | "execution_spans"
            | "session.list_worktrees"
            | "list_worktrees"
            | "session.worktree_diff_preview"
            | "worktree_diff_preview"
            | "session.worktree_diff_stats"
            | "worktree_diff_stats"
            | "session.list_races"
            | "list_races"
            | "session.preflight_race_winner"
            | "preflight_race_winner"
            | "session.list_snapshots"
            | "list_snapshots"
            | "session.snapshot_diff"
            | "snapshot_diff"
            | "session.list_recent_prompts"
            | "list_recent_prompts"
            | "session.list_workspace_files"
            | "list_workspace_files"
            | "session.pty_snapshot"
            | "pty_snapshot"
            | "session.focus_workspace"
            | "focus_workspace"
            | "profiles.list"
            | "session.list_profiles"
            | "profiles.set_default"
            | "policy.set_approval_mode"
            | "review.get"
            | "review.list"
            | "workspace.blackboard"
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
            Ok(stream) => {
                crate::daemon_ctl::verify_peer_euid(&stream)
                    .map_err(|e| EngineError::Transport(e.to_string()))?;
                return Ok(stream);
            }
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
    connect_event_stream_with_timeout(socket_path, EVENT_STREAM_ATTEMPT_TIMEOUT).await
}

pub(super) async fn connect_event_stream_with_timeout(
    socket_path: &Path,
    attempt_timeout: Duration,
) -> Result<Option<(BufReader<OwnedReadHalf>, OwnedWriteHalf)>, EngineError> {
    let stream = tokio::time::timeout(attempt_timeout, UnixStream::connect(socket_path))
        .await
        .map_err(|_| EngineError::Transport("event stream connect timed out".to_string()))?
        .map_err(|e| EngineError::Transport(e.to_string()))?;
    crate::daemon_ctl::verify_peer_euid(&stream)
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
    let n = tokio::time::timeout(
        attempt_timeout,
        crate::daemon::read_bounded_line(
            &mut reader,
            &mut ack,
            crate::daemon::MAX_NDJSON_FRAME_BYTES,
        ),
    )
    .await
    .map_err(|_| EngineError::Transport("event stream subscribe ack timed out".to_string()))?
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
    reader: BufReader<OwnedReadHalf>,
    writer: OwnedWriteHalf,
) -> mpsc::Receiver<EngineStreamEvent> {
    spawn_event_stream_with_reconnect_backoff(
        socket_path,
        reader,
        writer,
        ReconnectBackoff::default_daemon(),
    )
}

pub(super) fn spawn_event_stream_with_reconnect_backoff(
    socket_path: PathBuf,
    mut reader: BufReader<OwnedReadHalf>,
    mut writer: OwnedWriteHalf,
    mut backoff: ReconnectBackoff,
) -> mpsc::Receiver<EngineStreamEvent> {
    let (tx, rx) = mpsc::channel(4096);
    tokio::spawn(async move {
        let mut line = String::new();

        loop {
            let _keep_writer = &writer;
            let disconnect_reason = loop {
                line.clear();
                let read_res = tokio::select! {
                    _ = tx.closed() => return,
                    res = crate::daemon::read_bounded_line(
                        &mut reader,
                        &mut line,
                        crate::daemon::MAX_NDJSON_FRAME_BYTES,
                    ) => res,
                };
                match read_res {
                    Ok(0) => break "daemon closed event stream".to_string(),
                    Err(err) => break format!("event stream read error: {err}"),
                    Ok(_) => {
                        let trimmed = line.trim();
                        if trimmed.is_empty() {
                            continue;
                        }
                        match serde_json::from_str::<EngineStreamEvent>(trimmed) {
                            Ok(event) => {
                                if tx.send(event).await.is_err() {
                                    return;
                                }
                            }
                            Err(err) => {
                                tracing::warn!(
                                    error = %err,
                                    "ignoring malformed event from daemon stream"
                                );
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
                .await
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
                    let _ = tx
                        .send(EngineStreamEvent::DaemonDisconnected {
                            reason: "reconnect timed out — /:reload to retry".to_string(),
                        })
                        .await;
                    return;
                };
                tokio::select! {
                    _ = tx.closed() => return,
                    _ = tokio::time::sleep(delay) => {}
                }
                let connect_res = tokio::select! {
                    _ = tx.closed() => return,
                    res = connect_event_stream(&socket_path) => res,
                };
                if let Ok(Some((new_reader, new_writer))) = connect_res {
                    if tx.send(EngineStreamEvent::DaemonReconnected).await.is_err() {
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
        assert!(is_idempotent_rpc("profiles.list"));
        assert!(is_idempotent_rpc("session.list_profiles"));
        assert!(is_idempotent_rpc("profiles.set_default"));
        assert!(is_idempotent_rpc("policy.set_approval_mode"));
        assert!(!is_idempotent_rpc("session.send_turn"));
        assert!(!is_idempotent_rpc("session.send_thread_turn"));
        assert!(!is_idempotent_rpc("session.create_root_thread"));
        assert!(!is_idempotent_rpc("session.fork_thread"));
        assert!(!is_idempotent_rpc("session.shell"));
    }

    #[tokio::test]
    async fn connect_event_stream_times_out_when_ack_stalls() {
        use tokio::net::UnixListener;

        let temp = tempfile::tempdir().expect("tempdir");
        let sock = temp.path().join("stall_ack.sock");
        let listener = UnixListener::bind(&sock).expect("bind");

        let accept_task = tokio::spawn(async move {
            let (_stream, _) = listener.accept().await.expect("accept");
            tokio::time::sleep(Duration::from_secs(2)).await;
        });

        let err = connect_event_stream_with_timeout(&sock, Duration::from_millis(80))
            .await
            .expect_err("stalled subscribe ack must time out");
        assert!(
            err.to_string().contains("timed out"),
            "expected timeout error, got: {err}"
        );
        accept_task.abort();
    }

    #[tokio::test]
    async fn idle_event_stream_exits_immediately_when_receiver_drops() {
        use tokio::io::AsyncReadExt;
        use tokio::net::UnixListener;

        let temp = tempfile::tempdir().expect("tempdir");
        let sock = temp.path().join("idle_exit.sock");
        let listener = UnixListener::bind(&sock).expect("bind");

        let connect_fut = UnixStream::connect(&sock);
        let accept_fut = listener.accept();
        let (client_res, accept_res) = tokio::join!(connect_fut, accept_fut);
        let client_stream = client_res.expect("connect");
        let (mut server_stream, _) = accept_res.expect("accept");

        let (read, write) = client_stream.into_split();
        let rx = spawn_event_stream_with_reconnect(sock, BufReader::new(read), write);

        // Give the background task a moment to enter `read_line` while server stays completely idle.
        tokio::time::sleep(Duration::from_millis(20)).await;
        drop(rx);

        let mut buf = [0u8; 16];
        let eof = tokio::time::timeout(Duration::from_millis(300), server_stream.read(&mut buf))
            .await
            .expect("idle reader must exit promptly on tx.closed()")
            .expect("read");
        assert_eq!(
            eof, 0,
            "expected client socket halves to drop on tx.closed()"
        );
    }

    #[tokio::test]
    async fn reconnect_exhaustion_emits_timeout_notice_with_reload_hint() {
        use tokio::net::UnixListener;

        let temp = tempfile::tempdir().expect("tempdir");
        let sock = temp.path().join("exhaust.sock");
        let listener = UnixListener::bind(&sock).expect("bind");

        let (client_res, accept_res) = tokio::join!(UnixStream::connect(&sock), listener.accept());
        let client_stream = client_res.expect("connect");
        let (server_stream, _) = accept_res.expect("accept");
        drop(server_stream);
        drop(listener);
        let _ = std::fs::remove_file(&sock);

        let (read, write) = client_stream.into_split();
        let short_backoff = ReconnectBackoff::new(
            Duration::from_millis(10),
            Duration::from_millis(20),
            Duration::from_millis(60),
        );
        let mut rx = spawn_event_stream_with_reconnect_backoff(
            sock,
            BufReader::new(read),
            write,
            short_backoff,
        );

        let first = tokio::time::timeout(Duration::from_millis(300), rx.recv())
            .await
            .expect("initial disconnect")
            .expect("first event");
        assert!(matches!(
            first,
            EngineStreamEvent::DaemonDisconnected { .. }
        ));

        let second = tokio::time::timeout(Duration::from_millis(500), rx.recv())
            .await
            .expect("exhaustion notice")
            .expect("second event");
        match second {
            EngineStreamEvent::DaemonDisconnected { reason } => {
                assert_eq!(reason, "reconnect timed out — /:reload to retry");
            }
            other => panic!("expected DaemonDisconnected timeout notice, got {other:?}"),
        }

        let end = tokio::time::timeout(Duration::from_millis(200), rx.recv())
            .await
            .expect("channel close");
        assert!(end.is_none());
    }
}
