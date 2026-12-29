mod protocol;
pub mod resources;
pub mod tools;

#[cfg(test)]
mod tests;

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use grein_core::model::ThreadId;
use serde_json::Value;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt, BufReader};

use crate::engine::{parse_typed_id, GreinEngine};

use protocol::{handle_mcp_line, jsonrpc_error};

pub const MAX_MCP_FRAME_BYTES: usize = 1024 * 1024;
pub const ENV_DAEMON_SOCKET: &str = "GREIN_DAEMON_SOCKET";
pub const ENV_THREAD_ID: &str = "GREIN_THREAD_ID";
pub const ENV_WORKSPACE_ROOT: &str = "GREIN_WORKSPACE_ROOT";

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct McpDefaultContext {
    pub thread_id: Option<ThreadId>,
    pub workspace_root: Option<String>,
}

impl McpDefaultContext {
    #[must_use]
    pub fn from_env() -> Self {
        let raw_thread = std::env::var(ENV_THREAD_ID).ok();
        let raw_workspace = std::env::var(ENV_WORKSPACE_ROOT).ok();
        Self::from_raw(raw_thread.as_deref(), raw_workspace.as_deref())
    }

    #[must_use]
    pub fn from_raw(raw_thread_id: Option<&str>, raw_workspace_root: Option<&str>) -> Self {
        let thread_id = raw_thread_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .and_then(parse_typed_id::<ThreadId>);
        let workspace_root = raw_workspace_root
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        Self {
            thread_id,
            workspace_root,
        }
    }
}

#[must_use]
pub fn resolve_mcp_socket_override(
    cli_socket: Option<&Path>,
    env_socket: Option<&str>,
) -> Option<PathBuf> {
    if let Some(path) = cli_socket {
        return Some(path.to_path_buf());
    }
    env_socket
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
}

pub struct McpServer {
    engine: Arc<dyn GreinEngine>,
    default_context: McpDefaultContext,
    max_frame_bytes: usize,
}

impl McpServer {
    pub fn new(engine: Arc<dyn GreinEngine>, default_context: McpDefaultContext) -> Self {
        Self {
            engine,
            default_context,
            max_frame_bytes: MAX_MCP_FRAME_BYTES,
        }
    }

    pub fn with_max_frame_bytes(mut self, max_frame_bytes: usize) -> Self {
        self.max_frame_bytes = max_frame_bytes;
        self
    }

    pub async fn dispatch_line(&self, line: &str) -> Option<String> {
        handle_mcp_line(self.engine.as_ref(), &self.default_context, line).await
    }

    pub async fn serve<R, W>(&self, mut reader: R, mut writer: W) -> io::Result<()>
    where
        R: AsyncBufRead + Unpin,
        W: AsyncWrite + Unpin,
    {
        let mut line = String::new();
        loop {
            match read_mcp_frame_bounded(&mut reader, &mut line, self.max_frame_bytes).await {
                Ok(0) => break,
                Ok(_) => {
                    if let Some(response) = self.dispatch_line(&line).await {
                        write_ndjson_line(&mut writer, &response).await?;
                    }
                }
                Err(err) if err.kind() == io::ErrorKind::InvalidData => {
                    let response = jsonrpc_error(Value::Null, -32600, err.to_string()).to_string();
                    write_ndjson_line(&mut writer, &response).await?;
                }
                Err(err) => return Err(err),
            }
        }
        Ok(())
    }
}

async fn write_ndjson_line<W: AsyncWrite + Unpin>(writer: &mut W, payload: &str) -> io::Result<()> {
    writer.write_all(payload.as_bytes()).await?;
    writer.write_all(b"\n").await?;
    writer.flush().await
}

pub async fn serve_mcp_stdio(
    engine: Arc<dyn GreinEngine>,
    default_context: McpDefaultContext,
) -> io::Result<()> {
    let server = McpServer::new(engine, default_context);
    let stdin = BufReader::new(tokio::io::stdin());
    let stdout = tokio::io::stdout();
    server.serve(stdin, stdout).await
}

fn frame_overflow_error(max_bytes: usize) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("MCP frame exceeds maximum size of {max_bytes} bytes"),
    )
}

pub(crate) async fn read_mcp_frame_bounded<R: AsyncBufRead + Unpin>(
    reader: &mut R,
    out: &mut String,
    max_bytes: usize,
) -> io::Result<usize> {
    out.clear();
    let mut raw = Vec::new();
    let mut exceeded = false;

    loop {
        let available = reader.fill_buf().await?;
        if available.is_empty() {
            break;
        }
        if let Some(nl_pos) = available.iter().position(|&b| b == b'\n') {
            let take_len = nl_pos + 1;
            let over = exceeded || raw.len().saturating_add(take_len) > max_bytes;
            if !over {
                raw.extend_from_slice(&available[..take_len]);
            }
            reader.consume(take_len);
            if over {
                return Err(frame_overflow_error(max_bytes));
            }
            break;
        }
        let avail_len = available.len();
        if exceeded || raw.len().saturating_add(avail_len) > max_bytes {
            exceeded = true;
            raw.clear();
        } else {
            raw.extend_from_slice(available);
        }
        reader.consume(avail_len);
    }

    if exceeded {
        return Err(frame_overflow_error(max_bytes));
    }
    if raw.is_empty() {
        return Ok(0);
    }
    let decoded = String::from_utf8(raw).map_err(|err| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("invalid UTF-8 in MCP frame: {err}"),
        )
    })?;
    let len = decoded.len();
    *out = decoded;
    Ok(len)
}
