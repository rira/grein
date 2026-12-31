pub mod pool;
pub mod ssh_provider;

use std::fmt;
use std::path::{Path, PathBuf};

use async_trait::async_trait;
use grein_core::remote_group::RemoteGroupTarget;

pub use pool::{RemoteDaemonPoolPort, SshRemoteDaemonPool};

const MAX_USER_LEN: usize = 64;
const MAX_SOCKET_PATH_BYTES: usize = 108;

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
    ClientConnect(String),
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
            Self::ClientConnect(msg) => {
                write!(f, "Failed to connect to forwarded remote daemon socket: {msg}")
            }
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
    if raw.len() > MAX_SOCKET_PATH_BYTES {
        return Err(RemoteError::SocketPathInvalid(format!(
            "remote socket path must not exceed {MAX_SOCKET_PATH_BYTES} bytes"
        )));
    }
    if raw.chars().any(char::is_control) {
        return Err(RemoteError::SocketPathInvalid(
            "remote socket path must not contain control characters".to_string(),
        ));
    }
    if raw.chars().any(char::is_whitespace) {
        return Err(RemoteError::SocketPathInvalid(
            "remote socket path must not contain whitespace".to_string(),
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
    if raw.split('/').any(|seg| seg == "..") {
        return Err(RemoteError::SocketPathInvalid(
            "remote socket path must not contain '..' segments".to_string(),
        ));
    }
    Ok(PathBuf::from(raw))
}

fn validate_remote_user(user: &str) -> Result<(), RemoteError> {
    if user.is_empty() {
        return Err(RemoteError::InvalidTarget(
            "remote user must not be empty".to_string(),
        ));
    }
    if user.len() > MAX_USER_LEN {
        return Err(RemoteError::InvalidTarget(format!(
            "remote user must not exceed {MAX_USER_LEN} characters"
        )));
    }
    if user.starts_with('-') {
        return Err(RemoteError::InvalidTarget(
            "remote user must not start with '-'".to_string(),
        ));
    }
    if !user
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
    {
        return Err(RemoteError::InvalidTarget(
            "remote user must contain only [A-Za-z0-9._-]".to_string(),
        ));
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteTarget {
    host: String,
    user: Option<String>,
    port: Option<u16>,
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
            user: None,
            port: None,
            remote_socket: validated_socket,
        })
    }

    pub fn from_group_target(target: &RemoteGroupTarget) -> Result<Self, RemoteError> {
        target
            .validate()
            .map_err(|err| RemoteError::InvalidTarget(err.to_string()))?;
        let remote_socket = match target.remote_socket() {
            Some(raw) => Some(validate_remote_socket_path(raw)?),
            None => None,
        };
        Ok(Self {
            host: target.host().to_string(),
            user: target.user().map(ToOwned::to_owned),
            port: target.port(),
            remote_socket,
        })
    }

    pub fn with_user(mut self, user: impl Into<String>) -> Result<Self, RemoteError> {
        let user = user.into();
        if self.host.contains('@') {
            return Err(RemoteError::InvalidTarget(
                "remote host already includes a user prefix".to_string(),
            ));
        }
        validate_remote_user(&user)?;
        self.user = Some(user);
        Ok(self)
    }

    pub fn with_port(mut self, port: u16) -> Result<Self, RemoteError> {
        if port == 0 {
            return Err(RemoteError::InvalidTarget(
                "remote port must be in 1..=65535".to_string(),
            ));
        }
        self.port = Some(port);
        Ok(self)
    }

    pub fn validate(&self) -> Result<(), RemoteError> {
        if self.host.is_empty() {
            return Err(RemoteError::InvalidTarget(
                "remote host must not be empty".to_string(),
            ));
        }
        if self.host.starts_with('-') {
            return Err(RemoteError::InvalidTarget(
                "remote host must not start with '-'".to_string(),
            ));
        }
        if self.host.chars().any(char::is_control) {
            return Err(RemoteError::InvalidTarget(
                "remote host must not contain control characters".to_string(),
            ));
        }
        if self.host.chars().any(char::is_whitespace) {
            return Err(RemoteError::InvalidTarget(
                "remote host must not contain whitespace".to_string(),
            ));
        }
        if let Some(user) = self.user.as_deref() {
            if self.host.contains('@') {
                return Err(RemoteError::InvalidTarget(
                    "remote host already includes a user prefix".to_string(),
                ));
            }
            validate_remote_user(user)?;
        }
        if self.port == Some(0) {
            return Err(RemoteError::InvalidTarget(
                "remote port must be in 1..=65535".to_string(),
            ));
        }
        if let Some(path) = self.remote_socket.as_deref() {
            let raw = path.to_str().ok_or_else(|| {
                RemoteError::SocketPathInvalid("remote socket path must be valid UTF-8".to_string())
            })?;
            validate_remote_socket_path(raw)?;
        }
        Ok(())
    }

    #[must_use]
    pub fn host(&self) -> &str {
        &self.host
    }

    #[must_use]
    pub fn user(&self) -> Option<&str> {
        self.user.as_deref()
    }

    #[must_use]
    pub fn port(&self) -> Option<u16> {
        self.port
    }

    #[must_use]
    pub fn remote_socket(&self) -> Option<&Path> {
        self.remote_socket.as_deref()
    }

    #[must_use]
    pub fn ssh_destination(&self) -> String {
        let host = self
            .host
            .strip_prefix('[')
            .and_then(|s| s.strip_suffix(']'))
            .filter(|inner| inner.parse::<std::net::Ipv6Addr>().is_ok())
            .unwrap_or(&self.host);
        match &self.user {
            Some(user) => format!("{user}@{host}"),
            None => host.to_string(),
        }
    }
}

impl TryFrom<&RemoteGroupTarget> for RemoteTarget {
    type Error = RemoteError;

    fn try_from(target: &RemoteGroupTarget) -> Result<Self, Self::Error> {
        Self::from_group_target(target)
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
mod remote_status_schema_test;
#[cfg(test)]
#[path = "tests.rs"]
mod tests;
