use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use grein_core::model::{ThreadId, ThreadKind};
use grein_core::port::dto::{
    AgentOptionsSnapshot, AgentProviderInfo, EngineStreamEvent, PtyScreenSnapshot, ThreadMeta,
    WorktreeEntry,
};
use grein_core::port::ServerInfo;
use serde::de::DeserializeOwned;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::UnixStream;
use tokio::sync::{mpsc, Mutex as AsyncMutex};

use super::ports::{
    AgentTurnPort, AutocompleteContextPort, EngineEventPort, ShellUseCasePort,
    TerminalPtyUseCasePort, ThreadUseCasePort, WorktreeUseCasePort,
};
use super::reconnect;
use super::types::{
    parse_typed_id, AgentMetaEntry, EngineError, EngineEvent, ImageAttachment,
    PermissionDecisionPayload, SessionSnapshot, ShellCommandResult, ThreadSummary,
    TranscriptEntry, TurnDispatchResult,
};

struct SocketIo {
    reader: BufReader<OwnedReadHalf>,
    writer: OwnedWriteHalf,
}

impl SocketIo {
    async fn connect(socket_path: &Path) -> Result<Self, EngineError> {
        let stream = UnixStream::connect(socket_path)
            .await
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
        self.reader.read_line(line).await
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

    fn is_stale_daemon_terminal_rpc(method: &str) -> bool {
        matches!(
            method,
            "session.create_terminal"
                | "create_terminal"
                | "session.pty_write"
                | "pty_write"
                | "session.pty_resize"
                | "pty_resize"
                | "session.pty_snapshot"
                | "pty_snapshot"
                | "session.pty_scroll"
                | "pty_scroll"
                | "session.pty_restart"
                | "pty_restart"
                | "session.ensure_thread_worktree"
                | "ensure_thread_worktree"
                | "session.list_worktrees"
                | "list_worktrees"
                | "session.switch_thread_worktree"
                | "switch_thread_worktree"
                | "session.remove_worktree"
                | "remove_worktree"
                | "session.worktree_diff_preview"
                | "worktree_diff_preview"
                | "session.prune_worktrees"
                | "prune_worktrees"
                | "profiles.list"
                | "session.list_profiles"
                | "profiles.set_default"
                | "policy.set_approval_mode"
                | "session.focus_workspace"
                | "focus_workspace"
        )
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
        )
    }

    fn parse_rpc_response(method: &str, line: &str) -> Result<Value, EngineError> {
        let response: Value =
            serde_json::from_str(line.trim()).map_err(|e| EngineError::Protocol(e.to_string()))?;
        if let Some(error) = response.get("error") {
            let code = error.get("code").and_then(Value::as_i64);
            let message = error
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("unknown rpc error");
            if code == Some(-32601) && Self::is_optional_stale_empty_list_rpc(method) {
                return Ok(json!([]));
            }
            if code == Some(-32601) && Self::is_stale_daemon_terminal_rpc(method) {
                return Err(EngineError::Protocol(format!(
                    "running `grein daemon` appears outdated and needs to be restarted (`{method}`: {message})"
                )));
            }
            return Err(EngineError::Protocol(message.to_string()));
        }
        response
            .get("result")
            .cloned()
            .ok_or_else(|| EngineError::Protocol("response missing result".into()))
    }

    async fn send_on_locked_io<'a>(
        &self,
        io_guard: &'a mut Option<SocketIo>,
        payload: &[u8],
    ) -> Result<&'a mut SocketIo, EngineError> {
        if io_guard.is_none() {
            let mut fresh = SocketIo::connect(&self.socket_path).await?;
            fresh
                .write_request(payload)
                .await
                .map_err(|e| EngineError::Transport(e.to_string()))?;
            return Ok(io_guard.insert(fresh));
        }
        let write_err = {
            let io = io_guard
                .as_mut()
                .ok_or_else(|| EngineError::Transport("socket io unexpectedly missing".into()))?;
            io.write_request(payload).await.err()
        };
        if let Some(err) = write_err {
            *io_guard = None;
            if !reconnect::is_stale_socket_io_error(&err) {
                return Err(EngineError::Transport(err.to_string()));
            }
            let mut fresh = SocketIo::connect(&self.socket_path).await?;
            fresh
                .write_request(payload)
                .await
                .map_err(|e| EngineError::Transport(e.to_string()))?;
            return Ok(io_guard.insert(fresh));
        }
        io_guard
            .as_mut()
            .ok_or_else(|| EngineError::Transport("socket io unexpectedly missing".into()))
    }

    pub(super) async fn call(&self, method: &str, params: Value) -> Result<Value, EngineError> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let request = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        let payload = format!("{request}\n");
        let mut io_guard = self.io.lock().await;

        let mut line = String::new();
        let read_res = {
            let io = self
                .send_on_locked_io(&mut io_guard, payload.as_bytes())
                .await?;
            io.read_line(&mut line).await
        };
        match read_res {
            Ok(0) => {
                *io_guard = None;
                if !reconnect::is_idempotent_rpc(method) {
                    return Err(EngineError::Transport("daemon closed connection".into()));
                }
            }
            Err(err) => {
                *io_guard = None;
                if !reconnect::is_idempotent_rpc(method)
                    || !reconnect::is_stale_socket_io_error(&err)
                {
                    return Err(EngineError::Transport(err.to_string()));
                }
            }
            Ok(_) => return Self::parse_rpc_response(method, &line),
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
        Self::parse_rpc_response(method, &line)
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
        let read_bytes = reader
            .read_line(&mut line)
            .await
            .map_err(|e| EngineError::Transport(e.to_string()))?;
        if read_bytes == 0 {
            return Err(EngineError::Transport("daemon closed connection".into()));
        }
        Self::parse_rpc_response(method, &line)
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

        if let Some(existing) = io_guard.as_mut() {
            match Self::send_pty_write_once(existing, payload.as_bytes(), &mut line).await {
                Ok(()) => {
                    Self::parse_rpc_response("session.pty_write", &line)?;
                    return Ok(());
                }
                Err(err) if reconnect::is_stale_socket_io_error(&err) => {
                    *io_guard = None;
                }
                Err(err) => {
                    *io_guard = None;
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
        Self::parse_rpc_response("session.pty_write", &line)?;
        Ok(())
    }

    pub async fn ping(&self) -> Result<(), EngineError> {
        EngineEventPort::ping(self).await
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
        self.focus_workspace_with_params(Value::Object(params)).await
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

    pub async fn subscribe_events(
        &self,
    ) -> Result<Option<mpsc::UnboundedReceiver<EngineStreamEvent>>, EngineError> {
        EngineEventPort::subscribe_events(self).await
    }

    pub async fn ensure_main_thread(&self) -> Result<ThreadSummary, EngineError> {
        ThreadUseCasePort::ensure_main_thread(self).await
    }

    pub async fn send_turn(&self, prompt: &str) -> Result<TurnDispatchResult, EngineError> {
        AgentTurnPort::send_turn(self, prompt).await
    }

    pub async fn send_turn_for_thread(
        &self,
        thread_id: &str,
        prompt: &str,
    ) -> Result<TurnDispatchResult, EngineError> {
        AgentTurnPort::send_turn_for_thread(self, thread_id, prompt).await
    }

    pub async fn send_turn_with_attachments(
        &self,
        thread_id: &str,
        prompt: &str,
        attachments: &[ImageAttachment],
    ) -> Result<(), EngineError> {
        AgentTurnPort::send_turn_with_attachments(self, thread_id, prompt, attachments).await
    }

    pub async fn fork_thread(
        &self,
        parent_node_id: Option<&str>,
    ) -> Result<ThreadSummary, EngineError> {
        ThreadUseCasePort::fork_thread(self, parent_node_id).await
    }

    pub async fn fork_thread_with_title(
        &self,
        source_thread_or_node: Option<&str>,
        title: Option<&str>,
    ) -> Result<ThreadSummary, EngineError> {
        ThreadUseCasePort::fork_thread_with_title(self, source_thread_or_node, title).await
    }

    pub async fn fork_thread_with_provider(
        &self,
        source_thread_or_node: Option<&str>,
        title: Option<&str>,
        agent_provider: Option<&str>,
    ) -> Result<ThreadSummary, EngineError> {
        ThreadUseCasePort::fork_thread_with_provider(
            self,
            source_thread_or_node,
            title,
            agent_provider,
        )
        .await
    }

    pub async fn create_root_thread(&self, title: Option<&str>) -> Result<ThreadSummary, EngineError> {
        ThreadUseCasePort::create_root_thread(self, title).await
    }

    pub async fn create_root_thread_in_cwd(
        &self,
        title: Option<&str>,
        cwd: Option<&str>,
    ) -> Result<ThreadSummary, EngineError> {
        ThreadUseCasePort::create_root_thread_in_cwd(self, title, cwd).await
    }

    pub async fn create_agent_thread(
        &self,
        title: Option<&str>,
        cwd: Option<&str>,
        parent_thread_id: Option<&str>,
        agent_provider: Option<&str>,
    ) -> Result<ThreadSummary, EngineError> {
        ThreadUseCasePort::create_agent_thread(self, title, cwd, parent_thread_id, agent_provider)
            .await
    }

    pub async fn rename_thread(
        &self,
        thread_id: &str,
        title: &str,
    ) -> Result<ThreadSummary, EngineError> {
        ThreadUseCasePort::rename_thread(self, thread_id, title).await
    }

    pub async fn list_threads(&self) -> Result<Vec<ThreadSummary>, EngineError> {
        ThreadUseCasePort::list_threads(self).await
    }

    pub async fn get_transcript(&self) -> Result<Vec<TranscriptEntry>, EngineError> {
        ThreadUseCasePort::get_transcript(self).await
    }

    pub async fn get_thread_transcript(
        &self,
        thread_id: &str,
    ) -> Result<Vec<TranscriptEntry>, EngineError> {
        ThreadUseCasePort::get_thread_transcript(self, thread_id).await
    }

    pub async fn merge_thread(&self, thread_id: &str) -> Result<ThreadSummary, EngineError> {
        ThreadUseCasePort::merge_thread(self, thread_id).await
    }

    pub async fn merge_thread_with_summary(
        &self,
        source_id: &str,
        target_id: Option<&str>,
        summary: Option<&str>,
    ) -> Result<ThreadSummary, EngineError> {
        ThreadUseCasePort::merge_thread_with_summary(self, source_id, target_id, summary).await
    }

    pub async fn snapshot(&self) -> Result<SessionSnapshot, EngineError> {
        ThreadUseCasePort::snapshot(self).await
    }

    pub async fn resolve_permission(
        &self,
        decision: PermissionDecisionPayload,
    ) -> Result<EngineEvent, EngineError> {
        AgentTurnPort::resolve_permission(self, decision).await
    }

    pub async fn cancel_turn(&self, thread_id: &str) -> Result<(), EngineError> {
        AgentTurnPort::cancel_turn(self, thread_id).await
    }

    pub async fn run_shell_command(
        &self,
        thread_id: &str,
        command: &str,
    ) -> Result<ShellCommandResult, EngineError> {
        ShellUseCasePort::run_shell_command(self, thread_id, command).await
    }

    pub async fn agent_metadata(&self) -> Result<Vec<AgentMetaEntry>, EngineError> {
        AgentTurnPort::agent_metadata(self).await
    }

    pub async fn thread_metadata(&self) -> Result<Vec<ThreadMeta>, EngineError> {
        ThreadUseCasePort::thread_metadata(self).await
    }

    pub async fn delete_thread(&self, thread_id: &str) -> Result<String, EngineError> {
        ThreadUseCasePort::delete_thread(self, thread_id).await
    }

    pub async fn reset_thread_session(&self, thread_id: &str) -> Result<(), EngineError> {
        ThreadUseCasePort::reset_thread_session(self, thread_id).await
    }

    pub async fn set_thread_cwd(&self, thread_id: &str, cwd: &str) -> Result<String, EngineError> {
        ThreadUseCasePort::set_thread_cwd(self, thread_id, cwd).await
    }

    pub async fn agent_options(&self, thread_id: &str) -> Result<AgentOptionsSnapshot, EngineError> {
        AgentTurnPort::agent_options(self, thread_id).await
    }

    pub async fn set_agent_config(
        &self,
        thread_id: &str,
        config_id: &str,
        value: &str,
        set_default: bool,
    ) -> Result<AgentOptionsSnapshot, EngineError> {
        AgentTurnPort::set_agent_config(self, thread_id, config_id, value, set_default).await
    }

    pub async fn list_agent_providers(&self) -> Result<Vec<AgentProviderInfo>, EngineError> {
        AgentTurnPort::list_agent_providers(self).await
    }

    pub async fn switch_thread_provider(
        &self,
        thread_id: &str,
        provider: &str,
    ) -> Result<String, EngineError> {
        AgentTurnPort::switch_thread_provider(self, thread_id, provider).await
    }

    pub async fn create_terminal(
        &self,
        parent_thread_id: Option<&str>,
        title: Option<&str>,
        cwd: Option<&str>,
        rows: u16,
        cols: u16,
    ) -> Result<ThreadSummary, EngineError> {
        TerminalPtyUseCasePort::create_terminal(self, parent_thread_id, title, cwd, rows, cols)
            .await
    }

    pub async fn pty_write(&self, thread_id: &str, bytes: Vec<u8>) -> Result<(), EngineError> {
        TerminalPtyUseCasePort::pty_write(self, thread_id, bytes).await
    }

    pub async fn pty_resize(&self, thread_id: &str, rows: u16, cols: u16) -> Result<(), EngineError> {
        TerminalPtyUseCasePort::pty_resize(self, thread_id, rows, cols).await
    }

    pub async fn pty_snapshot(
        &self,
        thread_id: &str,
        rows: u16,
        cols: u16,
    ) -> Result<PtyScreenSnapshot, EngineError> {
        TerminalPtyUseCasePort::pty_snapshot(self, thread_id, rows, cols).await
    }

    pub async fn ensure_thread_worktree(&self, thread_id: &str) -> Result<String, EngineError> {
        WorktreeUseCasePort::ensure_thread_worktree(self, thread_id).await
    }

    pub async fn list_worktrees(&self) -> Result<Vec<WorktreeEntry>, EngineError> {
        WorktreeUseCasePort::list_worktrees(self).await
    }

    pub async fn switch_thread_worktree(
        &self,
        thread_id: &str,
        target_path: &str,
    ) -> Result<String, EngineError> {
        WorktreeUseCasePort::switch_thread_worktree(self, thread_id, target_path).await
    }

    pub async fn remove_worktree(&self, path: &str, force: bool) -> Result<(), EngineError> {
        WorktreeUseCasePort::remove_worktree(self, path, force).await
    }

    pub async fn worktree_diff_preview(&self, path: &str) -> Result<String, EngineError> {
        WorktreeUseCasePort::worktree_diff_preview(self, path).await
    }

    pub async fn prune_worktrees(&self) -> Result<String, EngineError> {
        WorktreeUseCasePort::prune_worktrees(self).await
    }

    pub async fn pty_scroll(
        &self,
        thread_id: &str,
        delta: isize,
    ) -> Result<PtyScreenSnapshot, EngineError> {
        TerminalPtyUseCasePort::pty_scroll(self, thread_id, delta).await
    }

    pub async fn pty_restart(
        &self,
        thread_id: &str,
        rows: u16,
        cols: u16,
    ) -> Result<PtyScreenSnapshot, EngineError> {
        TerminalPtyUseCasePort::pty_restart(self, thread_id, rows, cols).await
    }

    pub async fn list_recent_user_prompts(&self, limit: usize) -> Result<Vec<String>, EngineError> {
        AutocompleteContextPort::list_recent_user_prompts(self, limit).await
    }

    pub async fn list_workspace_files(&self, root: Option<&str>) -> Result<Vec<String>, EngineError> {
        AutocompleteContextPort::list_workspace_files(self, root).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
            let err = UnixSocketEngineClient::parse_rpc_response(method, &line)
                .expect_err("missing v0.10.x RPC must error");
            assert!(
                err.to_string().contains("outdated and needs to be restarted"),
                "expected outdated daemon hint for `{method}`, got: {err}"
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
                        if write.write_all(format!("{resp}\n").as_bytes()).await.is_err()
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
        client.pty_write("t-1", b"d".to_vec()).await.expect("reconnect pty_write 4");
        client.pty_write("t-1", b"e".to_vec()).await.expect("reused pty_write 5");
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
}
