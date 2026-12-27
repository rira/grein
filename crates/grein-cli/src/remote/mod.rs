pub mod ssh_provider;

use std::fmt;
use std::path::{Path, PathBuf};

use async_trait::async_trait;

#[derive(Debug)]
pub enum RemoteError {
    InvalidTarget(String),
    DaemonNotRunning {
        host: String,
        detail: Option<String>,
    },
    SshFailed(String),
    TunnelTimeout(String),
    SocketPathInvalid(String),
    Io(std::io::Error),
}

impl fmt::Display for RemoteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidTarget(msg) => write!(f, "Invalid remote target: {msg}"),
            Self::DaemonNotRunning { host, detail } => match detail {
                Some(d) if !d.is_empty() => write!(
                    f,
                    "Remote grein daemon is not running on {host}. Start it there with: grein daemon start ({d})"
                ),
                _ => write!(
                    f,
                    "Remote grein daemon is not running on {host}. Start it there with: grein daemon start"
                ),
            },
            Self::SshFailed(msg) => write!(f, "SSH connection failed: {msg}"),
            Self::TunnelTimeout(msg) => write!(f, "Timed out waiting for SSH tunnel: {msg}"),
            Self::SocketPathInvalid(msg) => write!(f, "Invalid remote socket path: {msg}"),
            Self::Io(err) => write!(f, "Remote transport I/O error: {err}"),
        }
    }
}

impl std::error::Error for RemoteError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(err) => Some(err),
            _ => None,
        }
    }
}

impl From<std::io::Error> for RemoteError {
    fn from(err: std::io::Error) -> Self {
        Self::Io(err)
    }
}

pub fn validate_remote_socket_path(raw: &str) -> Result<PathBuf, RemoteError> {
    if raw.is_empty() {
        return Err(RemoteError::SocketPathInvalid(
            "remote socket path must not be empty".to_string(),
        ));
    }
    if raw.chars().any(char::is_control) {
        return Err(RemoteError::SocketPathInvalid(
            "remote socket path must not contain control characters".to_string(),
        ));
    }
    if raw.contains(':') {
        return Err(RemoteError::SocketPathInvalid(
            "remote socket path must not contain ':'".to_string(),
        ));
    }
    if !raw.starts_with('/') {
        return Err(RemoteError::SocketPathInvalid(
            "remote socket path must be absolute".to_string(),
        ));
    }
    Ok(PathBuf::from(raw))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteTarget {
    host: String,
    remote_socket: Option<PathBuf>,
}

impl RemoteTarget {
    pub fn parse(host: &str, remote_socket: Option<PathBuf>) -> Result<Self, RemoteError> {
        let trimmed = host.trim();
        if trimmed.is_empty() {
            return Err(RemoteError::InvalidTarget(
                "remote host must not be empty".to_string(),
            ));
        }
        if trimmed.starts_with('-') {
            return Err(RemoteError::InvalidTarget(
                "remote host must not start with '-'".to_string(),
            ));
        }
        if trimmed.chars().any(char::is_control) {
            return Err(RemoteError::InvalidTarget(
                "remote host must not contain control characters".to_string(),
            ));
        }
        if trimmed.chars().any(char::is_whitespace) {
            return Err(RemoteError::InvalidTarget(
                "remote host must not contain whitespace".to_string(),
            ));
        }

        let validated_socket = match remote_socket {
            Some(path) => {
                let raw = path.to_str().ok_or_else(|| {
                    RemoteError::SocketPathInvalid(
                        "remote socket path must be valid UTF-8".to_string(),
                    )
                })?;
                Some(validate_remote_socket_path(raw)?)
            }
            None => None,
        };

        Ok(Self {
            host: trimmed.to_string(),
            remote_socket: validated_socket,
        })
    }

    pub fn host(&self) -> &str {
        &self.host
    }

    pub fn remote_socket(&self) -> Option<&Path> {
        self.remote_socket.as_deref()
    }
}

#[async_trait]
pub trait RemoteTunnelHandle: Send + Sync {
    fn local_socket_path(&self) -> &Path;
    fn host(&self) -> &str;
    fn is_alive(&mut self) -> bool;
    async fn shutdown(&mut self) {}
}

#[async_trait]
pub trait RemoteTransportPort: Send + Sync {
    async fn open_tunnel(
        &self,
        target: &RemoteTarget,
    ) -> Result<Box<dyn RemoteTunnelHandle>, RemoteError>;
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
