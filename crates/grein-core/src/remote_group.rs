use std::fmt;
use std::net::Ipv6Addr;

use serde::{Deserialize, Serialize};

use crate::error::{CoreError, Result};

const MAX_HOST_LEN: usize = 253;
const MAX_USER_LEN: usize = 64;
const MAX_SOCKET_PATH_BYTES: usize = 108;
const MAX_WORKSPACE_ROOT_BYTES: usize = 4096;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct RemoteTargetKey {
    host: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    user: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    port: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    remote_socket: Option<String>,
}

impl RemoteTargetKey {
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
    pub fn remote_socket(&self) -> Option<&str> {
        self.remote_socket.as_deref()
    }
}

impl fmt::Display for RemoteTargetKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(user) = &self.user {
            write!(f, "{user}@")?;
        }
        write!(f, "{}", self.host)?;
        if let Some(port) = self.port {
            write!(f, ":{port}")?;
        }
        if let Some(socket) = &self.remote_socket {
            write!(f, "({socket})")?;
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum GroupTarget {
    #[default]
    Local,
    Remote(RemoteGroupTarget),
}

impl GroupTarget {
    #[must_use]
    pub fn is_remote(&self) -> bool {
        matches!(self, Self::Remote(_))
    }

    #[must_use]
    pub fn as_remote(&self) -> Option<&RemoteGroupTarget> {
        match self {
            Self::Local => None,
            Self::Remote(target) => Some(target),
        }
    }
}

#[derive(Debug, Deserialize)]
struct RawRemoteGroupTarget {
    host: String,
    #[serde(default)]
    user: Option<String>,
    #[serde(default)]
    port: Option<u16>,
    #[serde(default)]
    remote_socket: Option<String>,
    #[serde(default)]
    remote_workspace_root: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "RawRemoteGroupTarget")]
pub struct RemoteGroupTarget {
    host: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    user: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    port: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    remote_socket: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    remote_workspace_root: Option<String>,
}

impl TryFrom<RawRemoteGroupTarget> for RemoteGroupTarget {
    type Error = CoreError;

    fn try_from(raw: RawRemoteGroupTarget) -> Result<Self> {
        let candidate = Self {
            host: raw.host,
            user: raw.user,
            port: raw.port,
            remote_socket: raw.remote_socket,
            remote_workspace_root: raw.remote_workspace_root,
        };
        candidate.validate()?;
        Ok(candidate)
    }
}

impl RemoteGroupTarget {
    pub fn new(host: impl Into<String>) -> Result<Self> {
        let candidate = Self {
            host: host.into(),
            user: None,
            port: None,
            remote_socket: None,
            remote_workspace_root: None,
        };
        candidate.validate()?;
        Ok(candidate)
    }

    pub fn with_user(mut self, user: impl Into<String>) -> Result<Self> {
        self.user = Some(user.into());
        self.validate()?;
        Ok(self)
    }

    pub fn with_port(mut self, port: u16) -> Result<Self> {
        self.port = Some(port);
        self.validate()?;
        Ok(self)
    }

    pub fn with_remote_socket(mut self, remote_socket: impl Into<String>) -> Result<Self> {
        self.remote_socket = Some(remote_socket.into());
        self.validate()?;
        Ok(self)
    }

    pub fn with_remote_workspace_root(
        mut self,
        remote_workspace_root: impl Into<String>,
    ) -> Result<Self> {
        self.remote_workspace_root = Some(remote_workspace_root.into());
        self.validate()?;
        Ok(self)
    }

    pub fn from_persisted_json(raw: &str) -> Result<Self> {
        let parsed: RawRemoteGroupTarget = serde_json::from_str(raw)?;
        Self::try_from(parsed)
    }

    pub fn validate(&self) -> Result<()> {
        let mut violations = Vec::new();
        validate_host(&self.host, &mut violations);
        if let Some(user) = self.user.as_deref() {
            validate_user(user, &mut violations);
        }
        if let Some(port) = self.port {
            validate_port(port, &mut violations);
        }
        if let Some(socket) = self.remote_socket.as_deref() {
            validate_remote_socket(socket, &mut violations);
        }
        if let Some(root) = self.remote_workspace_root.as_deref() {
            validate_remote_workspace_root(root, &mut violations);
        }
        if violations.is_empty() {
            Ok(())
        } else {
            Err(CoreError::Validation(violations.join("; ")))
        }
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
    pub fn remote_socket(&self) -> Option<&str> {
        self.remote_socket.as_deref()
    }

    #[must_use]
    pub fn remote_workspace_root(&self) -> Option<&str> {
        self.remote_workspace_root.as_deref()
    }

    #[must_use]
    pub fn ssh_destination(&self) -> String {
        let host = self
            .host
            .strip_prefix('[')
            .and_then(|s| s.strip_suffix(']'))
            .filter(|inner| inner.parse::<Ipv6Addr>().is_ok())
            .unwrap_or(&self.host);
        match &self.user {
            Some(user) => format!("{user}@{host}"),
            None => host.to_string(),
        }
    }

    #[must_use]
    pub fn target_key(&self) -> RemoteTargetKey {
        RemoteTargetKey {
            host: self.host.clone(),
            user: self.user.clone(),
            port: self.port,
            remote_socket: self.remote_socket.clone(),
        }
    }
}

fn is_shell_metachar(ch: char) -> bool {
    matches!(
        ch,
        '\'' | '"' | '`' | '$' | ';' | '|' | '&' | '<' | '>' | '(' | ')' | '\\' | '/'
    )
}

fn is_valid_bracketed_ipv6(host: &str) -> bool {
    host.strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .is_some_and(|inner| inner.parse::<Ipv6Addr>().is_ok())
}

fn has_parent_dir_segment(path: &str) -> bool {
    path.split('/').any(|seg| seg == "..")
}

fn validate_host(host: &str, violations: &mut Vec<String>) {
    if host.is_empty() {
        violations.push("host must not be empty".to_string());
        return;
    }
    if host.len() > MAX_HOST_LEN || host.chars().count() > MAX_HOST_LEN {
        violations.push(format!("host must not exceed {MAX_HOST_LEN} characters"));
    }
    if host.starts_with('-') {
        violations.push("host must not start with '-'".to_string());
    }
    if host.chars().any(char::is_whitespace) {
        violations.push("host must not contain whitespace".to_string());
    }
    if host.chars().any(char::is_control) {
        violations.push("host must not contain control characters".to_string());
    }
    if host.chars().any(is_shell_metachar) {
        violations.push("host must not contain shell metacharacters".to_string());
    }
    if host.contains('@') {
        violations.push("host must not contain '@'; specify user separately".to_string());
    }
    if (host.contains(':') || host.contains('[') || host.contains(']'))
        && !is_valid_bracketed_ipv6(host)
    {
        violations.push("host must not contain ':' or brackets except valid [IPv6]".to_string());
    }
}

fn validate_user(user: &str, violations: &mut Vec<String>) {
    if user.is_empty() {
        violations.push("user must not be empty".to_string());
        return;
    }
    if user.len() > MAX_USER_LEN {
        violations.push(format!("user must not exceed {MAX_USER_LEN} characters"));
    }
    if user.starts_with('-') {
        violations.push("user must not start with '-'".to_string());
    }
    if !user
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
    {
        violations.push("user must contain only [A-Za-z0-9._-]".to_string());
    }
}

fn validate_port(port: u16, violations: &mut Vec<String>) {
    if port == 0 {
        violations.push("port must be in 1..=65535".to_string());
    }
}

fn validate_remote_socket(socket: &str, violations: &mut Vec<String>) {
    if !socket.starts_with('/') {
        violations.push("remote_socket must be an absolute POSIX path".to_string());
    }
    if socket.len() > MAX_SOCKET_PATH_BYTES {
        violations.push(format!(
            "remote_socket must not exceed {MAX_SOCKET_PATH_BYTES} bytes"
        ));
    }
    if socket.chars().any(char::is_control) {
        violations.push("remote_socket must not contain control characters".to_string());
    }
    if socket.chars().any(char::is_whitespace) {
        violations.push("remote_socket must not contain whitespace".to_string());
    }
    if socket.contains(':') {
        violations.push("remote_socket must not contain ':'".to_string());
    }
    if has_parent_dir_segment(socket) {
        violations.push("remote_socket must not contain '..' path segments".to_string());
    }
}

fn validate_remote_workspace_root(root: &str, violations: &mut Vec<String>) {
    if !root.starts_with('/') {
        violations.push("remote_workspace_root must be an absolute POSIX path".to_string());
    }
    if root.len() > MAX_WORKSPACE_ROOT_BYTES {
        violations.push(format!(
            "remote_workspace_root must not exceed {MAX_WORKSPACE_ROOT_BYTES} bytes"
        ));
    }
    if root.chars().any(char::is_control) {
        violations.push("remote_workspace_root must not contain control characters".to_string());
    }
    if has_parent_dir_segment(root) {
        violations.push("remote_workspace_root must not contain '..' path segments".to_string());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_valid_hostname_user_port_socket_and_workspace_root() {
        let target = RemoteGroupTarget::new("dev-box.internal")
            .expect("valid host")
            .with_user("alice_dev-1.0")
            .expect("valid user")
            .with_port(2222)
            .expect("valid port")
            .with_remote_socket("/run/user/1000/grein.sock")
            .expect("valid socket")
            .with_remote_workspace_root("/home/alice/my repo/project")
            .expect("valid workspace root");

        assert_eq!(target.host(), "dev-box.internal");
        assert_eq!(target.user(), Some("alice_dev-1.0"));
        assert_eq!(target.port(), Some(2222));
        assert_eq!(target.remote_socket(), Some("/run/user/1000/grein.sock"));
        assert_eq!(
            target.remote_workspace_root(),
            Some("/home/alice/my repo/project")
        );
        assert_eq!(target.ssh_destination(), "alice_dev-1.0@dev-box.internal");
    }

    #[test]
    fn accepts_valid_bracketed_ipv6_literals() {
        for (host, unbracketed) in [
            ("[::1]", "::1"),
            ("[fe80::1]", "fe80::1"),
            ("[2001:db8::1]", "2001:db8::1"),
            ("[2001:db8::dead:beef]", "2001:db8::dead:beef"),
        ] {
            let target = RemoteGroupTarget::new(host).expect("valid bracketed IPv6");
            assert_eq!(target.host(), host);
            assert_eq!(target.ssh_destination(), unbracketed);

            let with_user = target.with_user("alice").expect("valid user");
            assert_eq!(with_user.ssh_destination(), format!("alice@{unbracketed}"));
        }
    }

    #[test]
    fn rejects_malformed_bracketed_ipv6_literals() {
        for host in ["[:::]", "[:::99999]", "[]", "[::1%eth0]", "[127.0.0.1]"] {
            let err = RemoteGroupTarget::new(host)
                .expect_err(&format!("expected validation failure for {host:?}"));
            assert!(matches!(err, CoreError::Validation(_)));
        }
    }

    #[test]
    fn rejects_host_ssh_option_injection_and_metacharacters() {
        let max_plus_one = "a".repeat(254);
        let invalid_hosts = [
            "",
            "   ",
            "-oProxyCommand=id",
            "-Jjump@evil",
            "--version",
            "host;id",
            "host|cat",
            "host&whoami",
            "host$(id)",
            "host`id`",
            "host'quote",
            "host\"quote",
            "host<in",
            "host>out",
            "host(sub)",
            "host\\escape",
            "host/path",
            "user@host",
            "host:22",
            "::1",
            "[not-ipv6]",
            "[::1]:22",
            "[::1]extra",
            "host name",
            "host\tname",
            "host\nname",
            "host\0name",
            "host\u{009B}name",
            max_plus_one.as_str(),
        ];

        for host in invalid_hosts {
            let err = RemoteGroupTarget::new(host)
                .expect_err(&format!("expected validation failure for host {host:?}"));
            assert!(matches!(err, CoreError::Validation(_)));
        }
    }

    #[test]
    fn rejects_invalid_user_vectors() {
        let too_long = "u".repeat(65);
        for user in [
            "",
            "-oProxyCommand=id",
            "-root",
            "alice@host",
            "alice;id",
            "alice smith",
            "alice/bob",
            "alice\n",
            too_long.as_str(),
        ] {
            let err = RemoteGroupTarget::new("devbox")
                .expect("valid host")
                .with_user(user)
                .expect_err(&format!("expected validation failure for user {user:?}"));
            assert!(matches!(err, CoreError::Validation(_)));
        }
    }

    #[test]
    fn rejects_port_zero_and_accepts_port_bounds() {
        let err = RemoteGroupTarget::new("devbox")
            .expect("valid host")
            .with_port(0)
            .expect_err("port 0 must fail");
        assert!(matches!(err, CoreError::Validation(_)));

        assert_eq!(
            RemoteGroupTarget::new("devbox")
                .expect("valid host")
                .with_port(1)
                .expect("port 1")
                .port(),
            Some(1)
        );
        assert_eq!(
            RemoteGroupTarget::new("devbox")
                .expect("valid host")
                .with_port(65535)
                .expect("port 65535")
                .port(),
            Some(65535)
        );
    }

    #[test]
    fn rejects_invalid_remote_socket_paths() {
        let exact_108 = format!("/{}", "a".repeat(107));
        assert!(RemoteGroupTarget::new("devbox")
            .expect("host")
            .with_remote_socket(&exact_108)
            .is_ok());

        let too_long_109 = format!("/{}", "a".repeat(108));
        for socket in [
            "",
            "relative/grein.sock",
            "/tmp/../etc/passwd",
            "/tmp/..",
            "/tmp/bad:sock",
            "/tmp/bad sock",
            "/tmp/bad\tsock",
            "/tmp/bad\nsock",
            "/tmp/bad\0sock",
            too_long_109.as_str(),
        ] {
            let err = RemoteGroupTarget::new("devbox")
                .expect("host")
                .with_remote_socket(socket)
                .expect_err(&format!(
                    "expected validation failure for remote_socket {socket:?}"
                ));
            assert!(matches!(err, CoreError::Validation(_)));
        }
    }

    #[test]
    fn rejects_invalid_remote_workspace_roots() {
        let exact_4096 = format!("/{}", "w".repeat(4095));
        assert!(RemoteGroupTarget::new("devbox")
            .expect("host")
            .with_remote_workspace_root(&exact_4096)
            .is_ok());

        let too_long_4097 = format!("/{}", "w".repeat(4096));
        for root in [
            "",
            "relative/repo",
            "/srv/../etc",
            "/srv/repo/..",
            "/srv/repo\nnext",
            "/srv/repo\0null",
            too_long_4097.as_str(),
        ] {
            let err = RemoteGroupTarget::new("devbox")
                .expect("host")
                .with_remote_workspace_root(root)
                .expect_err(&format!(
                    "expected validation failure for remote_workspace_root {root:?}"
                ));
            assert!(matches!(err, CoreError::Validation(_)));
        }
    }

    #[test]
    fn target_key_deduplicates_across_different_workspace_roots() {
        let a = RemoteGroupTarget::new("devbox.internal")
            .expect("host")
            .with_user("alice")
            .expect("user")
            .with_port(2222)
            .expect("port")
            .with_remote_workspace_root("/srv/repo-a")
            .expect("root a");
        let b = RemoteGroupTarget::new("devbox.internal")
            .expect("host")
            .with_user("alice")
            .expect("user")
            .with_port(2222)
            .expect("port")
            .with_remote_workspace_root("/srv/repo-b")
            .expect("root b");
        let different_port = RemoteGroupTarget::new("devbox.internal")
            .expect("host")
            .with_user("alice")
            .expect("user")
            .with_port(22)
            .expect("port");

        assert_eq!(a.target_key(), b.target_key());
        assert_ne!(a.target_key(), different_port.target_key());
    }

    #[test]
    fn deserialization_accumulates_and_rejects_tampered_payloads() {
        let raw = r#"{"host":"-oProxyCommand=id","user":"-bad","port":0,"remote_socket":"rel/../sock","remote_workspace_root":"rel/.."}"#;
        let err = RemoteGroupTarget::from_persisted_json(raw).expect_err("tampered JSON must fail");

        let CoreError::Validation(msg) = err else {
            panic!("expected CoreError::Validation, got {err:?}");
        };
        assert!(msg.contains("host"));
        assert!(msg.contains("user"));
        assert!(msg.contains("port"));
        assert!(msg.contains("remote_socket"));
        assert!(msg.contains("remote_workspace_root"));
    }

    #[test]
    fn group_target_default_is_local_and_roundtrips_json() {
        let local = GroupTarget::default();
        assert!(!local.is_remote());
        assert!(local.as_remote().is_none());

        let target = RemoteGroupTarget::new("devbox").expect("host");
        let remote = GroupTarget::Remote(target.clone());
        let json = serde_json::to_string(&remote).expect("serialize");
        let decoded: GroupTarget = serde_json::from_str(&json).expect("deserialize");

        assert_eq!(decoded, remote);
        assert!(decoded.is_remote());
        assert_eq!(decoded.as_remote(), Some(&target));
    }
}
