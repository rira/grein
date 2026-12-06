use std::path::Path;

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::UnixStream;

pub struct DaemonClient {
    reader: BufReader<OwnedReadHalf>,
    writer: OwnedWriteHalf,
    next_id: u64,
}

impl DaemonClient {
    pub fn new(stream: UnixStream) -> Self {
        let (read, writer) = stream.into_split();
        Self {
            reader: BufReader::new(read),
            writer,
            next_id: 1,
        }
    }

    pub async fn ping(&mut self) -> Result<String, std::io::Error> {
        self.send_command("ping").await
    }

    pub async fn send_turn(&mut self, prompt: &str) -> Result<String, std::io::Error> {
        self.send_command(&format!("send_turn:{prompt}")).await
    }

    pub async fn list_entries(&mut self) -> Result<String, std::io::Error> {
        self.send_command("list_entries").await
    }

    /// Sends a JSON-RPC 2.0 request and returns the full parsed response object.
    pub async fn json_rpc(&mut self, method: &str, params: Value) -> Result<Value, std::io::Error> {
        let id = self.next_id;
        self.next_id += 1;
        let request = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        self.writer
            .write_all(format!("{request}\n").as_bytes())
            .await?;
        self.writer.flush().await?;

        let mut line = String::new();
        let _ = self.reader.read_line(&mut line).await?;
        serde_json::from_str(line.trim())
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
    }

    pub async fn session_ping(&mut self) -> Result<Value, std::io::Error> {
        self.json_rpc("session.ping", json!({})).await
    }

    pub async fn session_ensure_main_thread(&mut self) -> Result<Value, std::io::Error> {
        self.json_rpc("session.ensure_main_thread", json!({}))
            .await
    }

    pub async fn session_send_turn(
        &mut self,
        thread_id: Option<&str>,
        prompt: &str,
    ) -> Result<Value, std::io::Error> {
        let params = match thread_id {
            Some(tid) => json!({"thread_id": tid, "prompt": prompt}),
            None => json!({"prompt": prompt}),
        };
        self.json_rpc("session.send_turn", params).await
    }

    pub async fn session_fork_thread(
        &mut self,
        parent_node_id: Option<&str>,
        title: Option<&str>,
    ) -> Result<Value, std::io::Error> {
        let mut params = serde_json::Map::new();
        if let Some(p) = parent_node_id {
            params.insert("parent_node_id".to_string(), json!(p));
        }
        if let Some(t) = title {
            params.insert("title".to_string(), json!(t));
        }
        self.json_rpc("session.fork_thread", Value::Object(params))
            .await
    }

    pub async fn session_list_threads(&mut self) -> Result<Value, std::io::Error> {
        self.json_rpc("session.list_threads", json!({})).await
    }

    pub async fn session_get_transcript(
        &mut self,
        thread_id: Option<&str>,
    ) -> Result<Value, std::io::Error> {
        let params = match thread_id {
            Some(tid) => json!({"thread_id": tid}),
            None => json!({}),
        };
        self.json_rpc("session.get_transcript", params).await
    }

    pub async fn session_create_root_thread(
        &mut self,
        title: Option<&str>,
    ) -> Result<Value, std::io::Error> {
        self.session_create_root_thread_in_cwd(title, None).await
    }

    pub async fn session_create_root_thread_in_cwd(
        &mut self,
        title: Option<&str>,
        cwd: Option<&str>,
    ) -> Result<Value, std::io::Error> {
        let mut params = serde_json::Map::new();
        if let Some(t) = title {
            params.insert("title".to_string(), json!(t));
        }
        if let Some(dir) = cwd {
            params.insert("cwd".to_string(), json!(dir));
        }
        self.json_rpc("session.create_root_thread", Value::Object(params))
            .await
    }

    pub async fn session_rename_thread(
        &mut self,
        thread_id: &str,
        title: &str,
    ) -> Result<Value, std::io::Error> {
        self.json_rpc(
            "session.rename_thread",
            json!({"thread_id": thread_id, "title": title}),
        )
        .await
    }

    pub async fn session_merge_thread(&mut self, thread_id: &str) -> Result<Value, std::io::Error> {
        self.json_rpc("session.merge_thread", json!({"thread_id": thread_id}))
            .await
    }

    pub async fn session_merge_thread_with_summary(
        &mut self,
        thread_id: &str,
        target_thread_id: Option<&str>,
        summary: Option<&str>,
    ) -> Result<Value, std::io::Error> {
        let mut params = serde_json::Map::new();
        params.insert("thread_id".to_string(), json!(thread_id));
        if let Some(target) = target_thread_id {
            params.insert("target_thread_id".to_string(), json!(target));
        }
        if let Some(sum) = summary {
            params.insert("summary".to_string(), json!(sum));
        }
        self.json_rpc("session.merge_thread", Value::Object(params))
            .await
    }

    pub async fn permissions_resolve(
        &mut self,
        request_id: &str,
        allow: bool,
    ) -> Result<Value, std::io::Error> {
        self.json_rpc(
            "permissions.resolve",
            json!({"request_id": request_id, "allow": allow}),
        )
        .await
    }

    pub async fn session_cancel(&mut self, thread_id: &str) -> Result<Value, std::io::Error> {
        self.json_rpc("session.cancel", json!({"thread_id": thread_id}))
            .await
    }

    pub async fn session_shell(
        &mut self,
        thread_id: &str,
        command: &str,
    ) -> Result<Value, std::io::Error> {
        self.json_rpc(
            "session.shell",
            json!({"thread_id": thread_id, "command": command}),
        )
        .await
    }

    pub async fn session_thread_metadata(&mut self) -> Result<Value, std::io::Error> {
        self.json_rpc("session.thread_metadata", json!({})).await
    }

    pub async fn session_delete_thread(&mut self, thread_id: &str) -> Result<Value, std::io::Error> {
        self.json_rpc("session.delete_thread", json!({"thread_id": thread_id}))
            .await
    }

    pub async fn session_create_terminal(
        &mut self,
        parent_thread_id: Option<&str>,
        title: Option<&str>,
        cwd: Option<&str>,
        rows: u16,
        cols: u16,
    ) -> Result<Value, std::io::Error> {
        let mut params = serde_json::Map::new();
        if let Some(pid) = parent_thread_id {
            params.insert("parent_thread_id".to_string(), json!(pid));
        }
        if let Some(t) = title {
            params.insert("title".to_string(), json!(t));
        }
        if let Some(dir) = cwd {
            params.insert("cwd".to_string(), json!(dir));
        }
        params.insert("rows".to_string(), json!(rows));
        params.insert("cols".to_string(), json!(cols));
        self.json_rpc("session.create_terminal", Value::Object(params))
            .await
    }

    pub async fn session_pty_write(
        &mut self,
        thread_id: &str,
        bytes: &[u8],
    ) -> Result<Value, std::io::Error> {
        self.json_rpc(
            "session.pty_write",
            json!({"thread_id": thread_id, "bytes": bytes}),
        )
        .await
    }

    pub async fn session_pty_resize(
        &mut self,
        thread_id: &str,
        rows: u16,
        cols: u16,
    ) -> Result<Value, std::io::Error> {
        self.json_rpc(
            "session.pty_resize",
            json!({"thread_id": thread_id, "rows": rows, "cols": cols}),
        )
        .await
    }

    pub async fn session_pty_snapshot(
        &mut self,
        thread_id: &str,
        rows: u16,
        cols: u16,
    ) -> Result<Value, std::io::Error> {
        self.json_rpc(
            "session.pty_snapshot",
            json!({"thread_id": thread_id, "rows": rows, "cols": cols}),
        )
        .await
    }

    pub async fn session_ensure_thread_worktree(
        &mut self,
        thread_id: &str,
    ) -> Result<Value, std::io::Error> {
        self.json_rpc(
            "session.ensure_thread_worktree",
            json!({"thread_id": thread_id}),
        )
        .await
    }

    pub async fn session_list_worktrees(&mut self) -> Result<Value, std::io::Error> {
        self.json_rpc("session.list_worktrees", json!({})).await
    }

    pub async fn session_switch_thread_worktree(
        &mut self,
        thread_id: &str,
        target_path: &str,
    ) -> Result<Value, std::io::Error> {
        self.json_rpc(
            "session.switch_thread_worktree",
            json!({"thread_id": thread_id, "target_path": target_path}),
        )
        .await
    }

    pub async fn session_remove_worktree(
        &mut self,
        path: &str,
        force: bool,
    ) -> Result<Value, std::io::Error> {
        self.json_rpc(
            "session.remove_worktree",
            json!({"path": path, "force": force}),
        )
        .await
    }

    pub async fn session_worktree_diff_preview(
        &mut self,
        path: &str,
    ) -> Result<Value, std::io::Error> {
        self.json_rpc("session.worktree_diff_preview", json!({"path": path}))
            .await
    }

    pub async fn session_prune_worktrees(&mut self) -> Result<Value, std::io::Error> {
        self.json_rpc("session.prune_worktrees", json!({})).await
    }

    pub async fn session_pty_scroll(
        &mut self,
        thread_id: &str,
        delta: isize,
    ) -> Result<Value, std::io::Error> {
        self.json_rpc(
            "session.pty_scroll",
            json!({"thread_id": thread_id, "delta": delta}),
        )
        .await
    }

    pub async fn session_pty_restart(
        &mut self,
        thread_id: &str,
        rows: u16,
        cols: u16,
    ) -> Result<Value, std::io::Error> {
        self.json_rpc(
            "session.pty_restart",
            json!({"thread_id": thread_id, "rows": rows, "cols": cols}),
        )
        .await
    }

    pub async fn session_list_recent_prompts(
        &mut self,
        limit: Option<usize>,
    ) -> Result<Value, std::io::Error> {
        let mut params = serde_json::Map::new();
        if let Some(l) = limit {
            params.insert("limit".to_string(), json!(l));
        }
        self.json_rpc("session.list_recent_prompts", Value::Object(params))
            .await
    }

    pub async fn session_list_workspace_files(
        &mut self,
        root: Option<&str>,
    ) -> Result<Value, std::io::Error> {
        let mut params = serde_json::Map::new();
        if let Some(r) = root {
            params.insert("root".to_string(), json!(r));
        }
        self.json_rpc("session.list_workspace_files", Value::Object(params))
            .await
    }

    pub async fn session_list_agent_providers(&mut self) -> Result<Value, std::io::Error> {
        self.json_rpc("session.list_agent_providers", json!({}))
            .await
    }

    pub async fn session_switch_thread_provider(
        &mut self,
        thread_id: &str,
        provider: &str,
    ) -> Result<Value, std::io::Error> {
        self.json_rpc(
            "session.switch_thread_provider",
            json!({"thread_id": thread_id, "provider": provider}),
        )
        .await
    }

    pub async fn session_create_agent_thread(
        &mut self,
        title: Option<&str>,
        cwd: Option<&str>,
        parent_thread_id: Option<&str>,
        agent_provider: Option<&str>,
    ) -> Result<Value, std::io::Error> {
        let mut params = serde_json::Map::new();
        if let Some(t) = title {
            params.insert("title".to_string(), json!(t));
        }
        if let Some(c) = cwd {
            params.insert("cwd".to_string(), json!(c));
        }
        if let Some(pid) = parent_thread_id {
            params.insert("parent_thread_id".to_string(), json!(pid));
        }
        if let Some(p) = agent_provider {
            params.insert("agent_provider".to_string(), json!(p));
        }
        self.json_rpc("session.create_root_thread", Value::Object(params))
            .await
    }

    pub async fn session_fork_thread_with_provider(
        &mut self,
        source_thread_id: Option<&str>,
        title: Option<&str>,
        agent_provider: Option<&str>,
    ) -> Result<Value, std::io::Error> {
        let mut params = serde_json::Map::new();
        if let Some(s) = source_thread_id {
            params.insert("source_thread_id".to_string(), json!(s));
        }
        if let Some(t) = title {
            params.insert("title".to_string(), json!(t));
        }
        if let Some(p) = agent_provider {
            params.insert("agent_provider".to_string(), json!(p));
        }
        self.json_rpc("session.fork_thread", Value::Object(params))
            .await
    }

    async fn send_command(&mut self, cmd: &str) -> Result<String, std::io::Error> {
        self.writer
            .write_all(format!("{cmd}\n").as_bytes())
            .await?;
        self.writer.flush().await?;

        let mut line = String::new();
        let _ = self.reader.read_line(&mut line).await?;
        Ok(line.trim().to_string())
    }
}

pub async fn connect_to_daemon<P: AsRef<Path>>(
    socket_path: P,
) -> Result<DaemonClient, std::io::Error> {
    let stream = UnixStream::connect(socket_path.as_ref()).await?;
    Ok(DaemonClient::new(stream))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn json_rpc_handles_coalesced_ndjson_responses_cleanly() {
        let (client_stream, mut server_stream) = UnixStream::pair().expect("unix stream pair");
        let mut client = DaemonClient::new(client_stream);

        server_stream
            .write_all(
                b"{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"first\":true}}\n{\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{\"second\":true}}\n",
            )
            .await
            .expect("write coalesced responses");
        server_stream.flush().await.expect("flush");

        let first = client
            .json_rpc("test.first", json!({}))
            .await
            .expect("first coalesced response");
        let second = client
            .json_rpc("test.second", json!({}))
            .await
            .expect("second coalesced response");

        assert_eq!(first["id"], 1);
        assert_eq!(first["result"]["first"], true);
        assert_eq!(second["id"], 2);
        assert_eq!(second["result"]["second"], true);
    }
}
