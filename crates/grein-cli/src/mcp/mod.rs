mod protocol;
pub mod resources;
pub mod tools;

#[cfg(test)]
mod tests;

use std::io;
use std::path::PathBuf;
use std::sync::Arc;

use serde_json::Value;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt, BufReader};

use crate::engine::GreinEngine;

use protocol::{handle_mcp_line, jsonrpc_error};
use resources::{read_only_blackboard_reader, BlackboardReader};

pub const MAX_MCP_FRAME_BYTES: usize = 1024 * 1024;

pub struct McpServer {
    engine: Arc<dyn GreinEngine>,
    blackboard_reader: BlackboardReader,
    max_frame_bytes: usize,
}

impl McpServer {
    pub fn new(engine: Arc<dyn GreinEngine>, db_path: Option<PathBuf>) -> Self {
        Self {
            engine,
            blackboard_reader: read_only_blackboard_reader(db_path),
            max_frame_bytes: MAX_MCP_FRAME_BYTES,
        }
    }

    pub fn with_max_frame_bytes(mut self, max_frame_bytes: usize) -> Self {
        self.max_frame_bytes = max_frame_bytes;
        self
    }

    pub async fn dispatch_line(&self, line: &str) -> Option<String> {
        handle_mcp_line(self.engine.as_ref(), &self.blackboard_reader, line).await
    }

    pub async fn serve<R, W>(&self, reader: R, mut writer: W) -> io::Result<()>
    where
        R: AsyncBufRead + Unpin,
        W: AsyncWrite + Unpin,
    {
        let mut reader = reader;
        let mut line = String::new();
        loop {
            match read_mcp_frame_bounded(&mut reader, &mut line, self.max_frame_bytes).await {
                Ok(0) => break,
                Ok(_) => {
                    if let Some(response) = self.dispatch_line(&line).await {
                        writer.write_all(response.as_bytes()).await?;
                        writer.write_all(b"\n").await?;
                        writer.flush().await?;
                    }
                }
                Err(err) if err.kind() == io::ErrorKind::InvalidData => {
                    let response = jsonrpc_error(Value::Null, -32600, err.to_string()).to_string();
                    writer.write_all(response.as_bytes()).await?;
                    writer.write_all(b"\n").await?;
                    writer.flush().await?;
                }
                Err(err) => return Err(err),
            }
        }
        Ok(())
    }
}

pub async fn serve_mcp_stdio(
    engine: Arc<dyn GreinEngine>,
    db_path: Option<PathBuf>,
) -> io::Result<()> {
    let server = McpServer::new(engine, db_path);
    let stdin = BufReader::new(tokio::io::stdin());
    let stdout = tokio::io::stdout();
    server.serve(stdin, stdout).await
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
            if exceeded || raw.len().saturating_add(take_len) > max_bytes {
                reader.consume(take_len);
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("MCP frame exceeds maximum size of {max_bytes} bytes"),
                ));
            }
            raw.extend_from_slice(&available[..take_len]);
            reader.consume(take_len);
            break;
        }
        let avail_len = available.len();
        if exceeded || raw.len().saturating_add(avail_len) > max_bytes {
            exceeded = true;
            raw.clear();
            reader.consume(avail_len);
            continue;
        }
        raw.extend_from_slice(available);
        reader.consume(avail_len);
    }

    if exceeded {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("MCP frame exceeds maximum size of {max_bytes} bytes"),
        ));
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
