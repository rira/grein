use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use grein_core::model::{ThreadId, ThreadKind};
use grein_core::port::ServerInfo;
use serde::de::DeserializeOwned;
use serde_json::{json, Value};
use tokio::io::{AsyncWriteExt, BufReader};
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::UnixStream;
use tokio::sync::Mutex as AsyncMutex;

use super::reconnect;
use super::types::{parse_typed_id, EngineError, ThreadSummary};

struct SocketIo {
    reader: BufReader<OwnedReadHalf>,
    writer: OwnedWriteHalf,
}

impl SocketIo {
    async fn connect(socket_path: &Path) -> Result<Self, EngineError> {
        let stream = UnixStream::connect(socket_path)
            .await
            .map_err(|e| EngineError::Transport(e.to_string()))?;
        crate::daemon_ctl::verify_peer_euid(&stream)
            .map_err(|e| EngineError::Transport(e.to_string()))?;
        let (read, writer) = stream.into_split();
        Ok(Self {
            reader: BufReader::new(read),
            writer,
        })
    }

    async fn write_request(&mut self, payload: &[u8]) -> std::io::Result<()> {
        self.writer.write_all(payload).await?;
        self.writer.flush().await
    }

    async fn read_line(&mut self, line: &mut String) -> std::io::Result<usize> {
        crate::daemon::read_bounded_line(
            &mut self.reader,
            line,
            crate::daemon::MAX_NDJSON_FRAME_BYTES,
        )
        .await
    }
}

/// Remote engine speaking newline-delimited JSON-RPC 2.0 over a Unix socket.
pub struct UnixSocketEngineClient {
    pub(super) socket_path: PathBuf,
    io: AsyncMutex<Option<SocketIo>>,
    pty_write_io: Arc<AsyncMutex<Option<SocketIo>>>,
    next_id: AtomicU64,
}

impl UnixSocketEngineClient {
    pub async fn connect<P: AsRef<Path>>(socket_path: P) -> Result<Self, EngineError> {
        let socket_path_buf = socket_path.as_ref().to_path_buf();
        let io = SocketIo::connect(&socket_path_buf).await?;
        Ok(Self {
            socket_path: socket_path_buf,
            io: AsyncMutex::new(Some(io)),
            pty_write_io: Arc::new(AsyncMutex::new(None)),
            next_id: AtomicU64::new(1),
        })
    }

    pub(crate) fn from_verified_stream(
        socket_path: PathBuf,
        stream: UnixStream,
    ) -> Result<Self, EngineError> {
        crate::daemon_ctl::verify_peer_euid(&stream)
            .map_err(|e| EngineError::Transport(e.to_string()))?;
        let (read, writer) = stream.into_split();
        let io = SocketIo {
            reader: BufReader::new(read),
            writer,
        };
        Ok(Self {
            socket_path,
            io: AsyncMutex::new(Some(io)),
            pty_write_io: Arc::new(AsyncMutex::new(None)),
            next_id: AtomicU64::new(1),
        })
    }

    pub(crate) async fn call_once_with_timeout(
        &self,
        method: &str,
        params: Value,
        timeout: std::time::Duration,
    ) -> Result<Value, EngineError> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let request = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        let payload = format!("{request}\n");
        let mut io_guard = self.io.lock().await;
        let mut io = io_guard
            .take()
            .ok_or_else(|| EngineError::Transport("daemon socket is not connected".into()))?;
        let mut line = String::new();
        let read_res = tokio::time::timeout(timeout, async {
            io.write_request(payload.as_bytes()).await?;
            io.read_line(&mut line).await
        })
        .await;
        match read_res {
            Ok(Ok(0)) => Err(EngineError::Transport("daemon closed connection".into())),
            Ok(Ok(_)) => {
                *io_guard = Some(io);
                Self::parse_rpc_response(method, id, &line)
            }
            Ok(Err(err)) => Err(EngineError::Transport(err.to_string())),
            Err(_) => Err(EngineError::Transport(format!(
                "daemon RPC `{method}` timed out"
            ))),
        }
    }

    pub(crate) async fn list_threads_single_conn(
        &self,
        timeout: std::time::Duration,
    ) -> Result<Vec<ThreadSummary>, EngineError> {
        let value = self
            .call_once_with_timeout("session.list_threads", json!({}), timeout)
            .await?;
        serde_json::from_value(value).map_err(|e| EngineError::Protocol(e.to_string()))
    }

    fn is_optional_stale_empty_list_rpc(method: &str) -> bool {
        matches!(
            method,
            "session.list_recent_prompts"
                | "list_recent_prompts"
                | "session.list_workspace_files"
                | "list_workspace_files"
                | "session.list_agent_providers"
                | "list_agent_providers"
                | "session.list_turn_queues"
                | "session.execution_spans"
                | "execution_spans"
                | "session.worktree_diff_stats"
                | "worktree_diff_stats"
                | "session.list_races"
                | "list_races"
                | "session.list_snapshots"
                | "list_snapshots"
        )
    }

    fn parse_rpc_response(
        method: &str,
        expected_id: u64,
        line: &str,
    ) -> Result<Value, EngineError> {
        let response: Value =
            serde_json::from_str(line.trim()).map_err(|e| EngineError::Protocol(e.to_string()))?;
        if response.get("id") != Some(&json!(expected_id)) {
            return Err(EngineError::Protocol(format!(
                "RPC `{method}` response id mismatch: expected {expected_id}, got {:?}",
                response.get("id")
            )));
        }
        if let Some(error) = response.get("error") {
            let code = error.get("code").and_then(Value::as_i64);
            let message = error
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("unknown rpc error");
            if code == Some(-32601) && Self::is_optional_stale_empty_list_rpc(method) {
                return Ok(json!([]));
            }
            if code == Some(-32601) {
                return Err(EngineError::Protocol(format!(
                    "running grein daemon is outdated — run /:reload --server to restart (`{method}`: {message})"
                )));
            }
            return Err(match code {
                Some(-32602) => EngineError::InvalidParams(message.to_string()),
                Some(-32004) => EngineError::NotFound(message.to_string()),
                Some(-32000) => EngineError::Transport(message.to_string()),
                _ => EngineError::Protocol(message.to_string()),
            });
        }
        response
            .get("result")
            .cloned()
            .ok_or_else(|| EngineError::Protocol("response missing result".into()))
    }

    async fn send_taking_io(
        &self,
        existing: Option<SocketIo>,
        payload: &[u8],
    ) -> Result<SocketIo, EngineError> {
        let Some(mut io) = existing else {
            let mut fresh = SocketIo::connect(&self.socket_path).await?;
            fresh
                .write_request(payload)
                .await
                .map_err(|e| EngineError::Transport(e.to_string()))?;
            return Ok(fresh);
        };
        if let Err(err) = io.write_request(payload).await {
            if !reconnect::is_stale_socket_io_error(&err) {
                return Err(EngineError::Transport(err.to_string()));
            }
            let mut fresh = SocketIo::connect(&self.socket_path).await?;
            fresh
                .write_request(payload)
                .await
                .map_err(|e| EngineError::Transport(e.to_string()))?;
            return Ok(fresh);
        }
        Ok(io)
    }

    pub(super) async fn call(&self, method: &str, params: Value) -> Result<Value, EngineError> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let request = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        let payload = format!("{request}\n");
        let mut io_guard = self.io.lock().await;

        let mut io = self
            .send_taking_io(io_guard.take(), payload.as_bytes())
            .await?;
        let mut line = String::new();
        match io.read_line(&mut line).await {
            Ok(0) => {
                if !reconnect::is_idempotent_rpc(method) {
                    return Err(EngineError::Transport("daemon closed connection".into()));
                }
            }
            Err(err) => {
                if !reconnect::is_idempotent_rpc(method)
                    || !reconnect::is_stale_socket_io_error(&err)
                {
                    return Err(EngineError::Transport(err.to_string()));
                }
            }
            Ok(_) => {
                *io_guard = Some(io);
                return Self::parse_rpc_response(method, id, &line);
            }
        }

        // Single retry for idempotent RPCs when an idle shared connection closed or reset.
        let mut fresh = SocketIo::connect(&self.socket_path).await?;
        fresh
            .write_request(payload.as_bytes())
            .await
            .map_err(|e| EngineError::Transport(e.to_string()))?;
        line.clear();
        let retry_bytes = match fresh.read_line(&mut line).await {
            Ok(0) => return Err(EngineError::Transport("daemon closed connection".into())),
            Err(err) => return Err(EngineError::Transport(err.to_string())),
            Ok(n) => n,
        };
        let _ = retry_bytes;
        *io_guard = Some(fresh);
        Self::parse_rpc_response(method, id, &line)
    }

    pub(super) async fn call_dedicated(
        &self,
        method: &str,
        params: Value,
    ) -> Result<Value, EngineError> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let request = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        let stream = reconnect::connect_dedicated_with_retry(&self.socket_path).await?;
        let (read, mut writer) = stream.into_split();
        writer
            .write_all(format!("{request}\n").as_bytes())
            .await
            .map_err(|e| EngineError::Transport(e.to_string()))?;
        writer
            .flush()
            .await
            .map_err(|e| EngineError::Transport(e.to_string()))?;
        let mut reader = BufReader::new(read);
        let mut line = String::new();
        let read_bytes = crate::daemon::read_bounded_line(
            &mut reader,
            &mut line,
            crate::daemon::MAX_NDJSON_FRAME_BYTES,
        )
        .await
        .map_err(|e| EngineError::Transport(e.to_string()))?;
        if read_bytes == 0 {
            return Err(EngineError::Transport("daemon closed connection".into()));
        }
        Self::parse_rpc_response(method, id, &line)
    }

    pub(super) async fn call_typed<T: DeserializeOwned>(
        &self,
        method: &str,
        params: Value,
    ) -> Result<T, EngineError> {
        let value = self.call(method, params).await?;
        serde_json::from_value(value).map_err(|e| EngineError::Protocol(e.to_string()))
    }

    pub(super) async fn call_dedicated_typed<T: DeserializeOwned>(
        &self,
        method: &str,
        params: Value,
    ) -> Result<T, EngineError> {
        let value = self.call_dedicated(method, params).await?;
        serde_json::from_value(value).map_err(|e| EngineError::Protocol(e.to_string()))
    }

    async fn send_pty_write_once(
        io: &mut SocketIo,
        payload: &[u8],
        line: &mut String,
    ) -> Result<(), std::io::Error> {
        io.write_request(payload).await?;
        line.clear();
        let bytes = io.read_line(line).await?;
        if bytes == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "daemon closed connection",
            ));
        }
        Ok(())
    }

    pub(super) async fn call_pty_write(
        &self,
        thread_id: &str,
        bytes: &[u8],
    ) -> Result<(), EngineError> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let request = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "session.pty_write",
            "params": {"thread_id": thread_id, "bytes": bytes}
        });
        let payload = format!("{request}\n");
        let mut io_guard = self.pty_write_io.lock().await;
        let mut line = String::new();

        if let Some(mut existing) = io_guard.take() {
            match Self::send_pty_write_once(&mut existing, payload.as_bytes(), &mut line).await {
                Ok(()) => {
                    *io_guard = Some(existing);
                    Self::parse_rpc_response("session.pty_write", id, &line)?;
                    return Ok(());
                }
                Err(err) if reconnect::is_stale_socket_io_error(&err) => {}
                Err(err) => {
                    return Err(EngineError::Transport(err.to_string()));
                }
            }
        }

        let stream = reconnect::connect_dedicated_with_retry(&self.socket_path).await?;
        let (read, writer) = stream.into_split();
        let mut fresh = SocketIo {
            reader: BufReader::new(read),
            writer,
        };
        if let Err(err) = Self::send_pty_write_once(&mut fresh, payload.as_bytes(), &mut line).await
        {
            return Err(EngineError::Transport(err.to_string()));
        }
        *io_guard = Some(fresh);
        Self::parse_rpc_response("session.pty_write", id, &line)?;
        Ok(())
    }

    pub async fn fetch_server_info(&self) -> Result<ServerInfo, EngineError> {
        self.call_typed("session.ping", json!({})).await
    }

    pub async fn focus_workspace(&self, cwd: &Path) -> Result<ThreadId, EngineError> {
        self.focus_workspace_with_params(json!({ "cwd": cwd.to_string_lossy() }))
            .await
    }

    pub async fn focus_workspace_for_mode(
        &self,
        cwd: &Path,
        kind: ThreadKind,
    ) -> Result<ThreadId, EngineError> {
        self.focus_workspace_for_mode_and_profile(cwd, kind, None)
            .await
    }

    pub async fn focus_workspace_for_mode_and_profile(
        &self,
        cwd: &Path,
        kind: ThreadKind,
        profile_id: Option<&str>,
    ) -> Result<ThreadId, EngineError> {
        let kind_str = match kind {
            ThreadKind::Agent => "agent",
            ThreadKind::Terminal => "terminal",
            ThreadKind::Group => {
                return Err(EngineError::InvalidParams(
                    "cannot focus workspace root as a group thread".to_string(),
                ));
            }
        };
        let mut params = serde_json::Map::new();
        params.insert("cwd".to_string(), json!(cwd.to_string_lossy()));
        params.insert("kind".to_string(), json!(kind_str));
        if let Some(pid) = profile_id.map(str::trim).filter(|s| !s.is_empty()) {
            params.insert("profile_id".to_string(), json!(pid));
        }
        self.focus_workspace_with_params(Value::Object(params))
            .await
    }

    async fn focus_workspace_with_params(&self, params: Value) -> Result<ThreadId, EngineError> {
        let value = self
            .call_dedicated("session.focus_workspace", params)
            .await?;
        let raw = value
            .get("thread_id")
            .and_then(Value::as_str)
            .ok_or_else(|| EngineError::Protocol("response missing thread_id".into()))?;
        parse_typed_id(raw)
            .ok_or_else(|| EngineError::Protocol(format!("invalid thread_id `{raw}`")))
    }
}

#[cfg(test)]
mod tests {
    use super::super::ports::{EngineEventPort, TerminalPtyUseCasePort};
    use super::*;
    use tokio::io::AsyncBufReadExt;

    #[test]
    fn parse_rpc_response_flags_missing_v010_methods_as_outdated_daemon() {
        for method in [
            "profiles.list",
            "session.list_profiles",
            "profiles.set_default",
            "policy.set_approval_mode",
            "session.focus_workspace",
        ] {
            let line = format!(
                r#"{{"jsonrpc":"2.0","id":1,"error":{{"code":-32601,"message":"method not found: {method}"}}}}"#
            );
            let err = UnixSocketEngineClient::parse_rpc_response(method, 1, &line)
                .expect_err("missing v0.10.x RPC must error");
            assert!(
                err.to_string().contains(
                    "running grein daemon is outdated — run /:reload --server to restart"
                ),
                "expected outdated daemon hint for `{method}`, got: {err}"
            );
        }
    }

    #[test]
    fn parse_rpc_response_flags_missing_session_resume_methods_as_outdated_daemon() {
        for method in [
            "session.list_agent_sessions",
            "session.resume_agent_session",
        ] {
            let line = format!(
                r#"{{"jsonrpc":"2.0","id":1,"error":{{"code":-32601,"message":"method not found: {method}"}}}}"#
            );
            let err = UnixSocketEngineClient::parse_rpc_response(method, 1, &line)
                .expect_err("missing resume RPC must error");
            let msg = err.to_string();
            assert!(
                msg.contains("running grein daemon is outdated — run /:reload --server to restart"),
                "expected outdated daemon guidance for `{method}`, got: {msg}"
            );
            assert!(
                msg.contains(&format!("`{method}`: method not found: {method}")),
                "expected preserved method and message for `{method}`, got: {msg}"
            );
        }
    }

    #[tokio::test]
    async fn pty_write_reuses_persistent_socket_and_recovers_from_disconnect() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use tokio::net::UnixListener;

        let temp = tempfile::tempdir().expect("tempdir");
        let sock = temp.path().join("persistent_pty_write.sock");
        let listener = UnixListener::bind(&sock).expect("bind");
        let accept_count = Arc::new(AtomicUsize::new(0));
        let pty_writes_seen = Arc::new(std::sync::Mutex::new(Vec::<Vec<u8>>::new()));

        let accept_count_srv = Arc::clone(&accept_count);
        let writes_srv = Arc::clone(&pty_writes_seen);
        let server = tokio::spawn(async move {
            let mut dropped_first_pty_conn = false;
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let conn_idx = accept_count_srv.fetch_add(1, Ordering::SeqCst);
                let writes_conn = Arc::clone(&writes_srv);
                let should_drop_after_3 = conn_idx == 1 && !dropped_first_pty_conn;
                if should_drop_after_3 {
                    dropped_first_pty_conn = true;
                }
                tokio::spawn(async move {
                    let (read, mut write) = stream.into_split();
                    let mut lines = BufReader::new(read).lines();
                    let mut count_on_conn = 0usize;
                    while let Ok(Some(line)) = lines.next_line().await {
                        let req: Value = serde_json::from_str(&line).expect("json rpc");
                        let id = req.get("id").cloned().unwrap_or(Value::Null);
                        let method = req.get("method").and_then(Value::as_str).unwrap_or("");
                        if method == "session.pty_write" {
                            let bytes: Vec<u8> =
                                serde_json::from_value(req["params"]["bytes"].clone())
                                    .expect("bytes");
                            writes_conn.lock().unwrap().push(bytes);
                            count_on_conn += 1;
                        }
                        let resp = json!({"jsonrpc": "2.0", "id": id, "result": {"ok": true}});
                        if write
                            .write_all(format!("{resp}\n").as_bytes())
                            .await
                            .is_err()
                            || write.flush().await.is_err()
                        {
                            break;
                        }
                        if should_drop_after_3 && count_on_conn == 3 {
                            // Simulate daemon closing/restarting after 3 writes.
                            break;
                        }
                    }
                });
            }
        });

        let client = UnixSocketEngineClient::connect(&sock)
            .await
            .expect("connect");
        // Ensure `self.io` is accepted before counting `pty_write_io` connections.
        client.ping().await.expect("ping");
        assert_eq!(accept_count.load(Ordering::SeqCst), 1);

        for b in [b"a".to_vec(), b"b".to_vec(), b"c".to_vec()] {
            client.pty_write("t-1", b).await.expect("pty_write");
        }
        // All 3 writes must reuse the single persistent `pty_write_io` connection (1 + 1 = 2 accepts).
        assert_eq!(accept_count.load(Ordering::SeqCst), 2);

        // Give server task a moment to drop the connection after the 3rd write.
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;

        // 4th and 5th writes must auto-reconnect once on EOF/broken pipe and reuse the new socket.
        client
            .pty_write("t-1", b"d".to_vec())
            .await
            .expect("reconnect pty_write 4");
        client
            .pty_write("t-1", b"e".to_vec())
            .await
            .expect("reused pty_write 5");
        assert_eq!(accept_count.load(Ordering::SeqCst), 3);
        assert_eq!(
            *pty_writes_seen.lock().unwrap(),
            vec![
                b"a".to_vec(),
                b"b".to_vec(),
                b"c".to_vec(),
                b"d".to_vec(),
                b"e".to_vec(),
            ]
        );

        server.abort();
    }

    #[test]
    fn parse_rpc_response_maps_error_codes_to_typed_engine_errors() {
        let invalid_line =
            r#"{"jsonrpc":"2.0","id":1,"error":{"code":-32602,"message":"bad param"}}"#;
        let err_invalid =
            UnixSocketEngineClient::parse_rpc_response("session.ping", 1, invalid_line)
                .expect_err("must error");
        assert!(matches!(err_invalid, EngineError::InvalidParams(ref m) if m == "bad param"));

        let not_found_line =
            r#"{"jsonrpc":"2.0","id":1,"error":{"code":-32004,"message":"missing thread"}}"#;
        let err_not_found =
            UnixSocketEngineClient::parse_rpc_response("session.ping", 1, not_found_line)
                .expect_err("must error");
        assert!(matches!(err_not_found, EngineError::NotFound(ref m) if m == "missing thread"));

        let transport_line =
            r#"{"jsonrpc":"2.0","id":1,"error":{"code":-32000,"message":"backend failed"}}"#;
        let err_transport =
            UnixSocketEngineClient::parse_rpc_response("session.ping", 1, transport_line)
                .expect_err("must error");
        assert!(matches!(err_transport, EngineError::Transport(ref m) if m == "backend failed"));
    }

    #[test]
    fn parse_rpc_response_rejects_mismatched_or_missing_id() {
        let wrong_id = r#"{"jsonrpc":"2.0","id":2,"result":{"ok":true}}"#;
        let err = UnixSocketEngineClient::parse_rpc_response("session.ping", 1, wrong_id)
            .expect_err("mismatched id must error");
        assert!(matches!(err, EngineError::Protocol(ref m) if m.contains("id mismatch")));

        let missing_id = r#"{"jsonrpc":"2.0","result":{"ok":true}}"#;
        let err2 = UnixSocketEngineClient::parse_rpc_response("session.ping", 1, missing_id)
            .expect_err("missing id must error");
        assert!(matches!(err2, EngineError::Protocol(ref m) if m.contains("id mismatch")));
    }

    #[tokio::test]
    async fn read_bounded_line_rejects_oversized_frame_without_oom() {
        let mut cursor = BufReader::new(&b"{\"big\":\"0123456789abcdef\"}\n"[..]);
        let mut line = String::new();
        let err = crate::daemon::read_bounded_line(&mut cursor, &mut line, 10)
            .await
            .expect_err("frame over max length must fail");
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
    }

    #[tokio::test]
    async fn call_once_with_timeout_drops_socket_on_cancel_preventing_desync() {
        use tokio::net::UnixListener;

        let temp = tempfile::tempdir().expect("tempdir");
        let sock = temp.path().join("cancel_once.sock");
        let listener = UnixListener::bind(&sock).expect("bind");
        let first_received = Arc::new(tokio::sync::Notify::new());
        let first_received_srv = Arc::clone(&first_received);
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.expect("accept");
            let (read, mut write) = stream.into_split();
            let mut lines = BufReader::new(read).lines();
            if let Ok(Some(line)) = lines.next_line().await {
                let req: Value = serde_json::from_str(&line).expect("json");
                let id = req.get("id").cloned().unwrap_or(Value::Null);
                first_received_srv.notify_one();
                tokio::time::sleep(std::time::Duration::from_millis(80)).await;
                let resp = json!({"jsonrpc": "2.0", "id": id, "result": {"stale": true}});
                let _ = write.write_all(format!("{resp}\n").as_bytes()).await;
                let _ = write.flush().await;
            }
            if let Ok(Some(line)) = lines.next_line().await {
                let req: Value = serde_json::from_str(&line).expect("json");
                let id = req.get("id").cloned().unwrap_or(Value::Null);
                let resp = json!({"jsonrpc": "2.0", "id": id, "result": {"fresh": true}});
                let _ = write.write_all(format!("{resp}\n").as_bytes()).await;
                let _ = write.flush().await;
            }
        });

        let client = UnixSocketEngineClient::connect(&sock)
            .await
            .expect("connect");
        let res = tokio::time::timeout(std::time::Duration::from_secs(3), async {
            let first = Box::pin(client.call_once_with_timeout(
                "session.ping",
                json!({}),
                std::time::Duration::from_secs(5),
            ));
            tokio::select! {
                _ = first => panic!("first call should have been cancelled before completing"),
                _ = first_received.notified() => {}
            }
            client
                .call_once_with_timeout(
                    "session.ping",
                    json!({}),
                    std::time::Duration::from_secs(2),
                )
                .await
        })
        .await
        .expect("outer timeout");
        server.abort();
        assert!(
            res.is_err(),
            "socket must be dropped when future is cancelled mid-read, got {res:?}"
        );
    }

    #[tokio::test]
    async fn call_drops_socket_on_cancel_preventing_desync() {
        use tokio::net::UnixListener;

        let temp = tempfile::tempdir().expect("tempdir");
        let sock = temp.path().join("cancel_call.sock");
        let listener = UnixListener::bind(&sock).expect("bind");
        let first_received = Arc::new(tokio::sync::Notify::new());
        let first_received_srv = Arc::clone(&first_received);
        let server = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let first_notify = Arc::clone(&first_received_srv);
                tokio::spawn(async move {
                    let (read, mut write) = stream.into_split();
                    let mut lines = BufReader::new(read).lines();
                    while let Ok(Some(line)) = lines.next_line().await {
                        let req: Value = serde_json::from_str(&line).expect("json");
                        let id = req.get("id").cloned().unwrap_or(Value::Null);
                        let tag = req["params"]["tag"].as_str().unwrap_or("").to_string();
                        if tag == "first" {
                            first_notify.notify_one();
                            tokio::time::sleep(std::time::Duration::from_millis(80)).await;
                        }
                        let resp = json!({"jsonrpc": "2.0", "id": id, "result": {"tag": tag}});
                        if write
                            .write_all(format!("{resp}\n").as_bytes())
                            .await
                            .is_err()
                            || write.flush().await.is_err()
                        {
                            break;
                        }
                    }
                });
            }
        });

        let client = UnixSocketEngineClient::connect(&sock)
            .await
            .expect("connect");
        let val = tokio::time::timeout(std::time::Duration::from_secs(3), async {
            let first = Box::pin(client.call("session.ping", json!({"tag": "first"})));
            tokio::select! {
                _ = first => panic!("first call should have been cancelled before completing"),
                _ = first_received.notified() => {}
            }
            client
                .call("session.ping", json!({"tag": "second"}))
                .await
                .expect("second call must succeed on fresh socket")
        })
        .await
        .expect("outer timeout");
        server.abort();
        assert_eq!(val["tag"], "second");
    }
}
