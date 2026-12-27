use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use tokio::sync::mpsc;

use crate::mcp::AcpMcpServer;
use crate::protocol::{
    AcpConfigOption, AcpInitializeResult, AcpSessionInfo, AcpSessionSummary, DriverEvent,
};

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpImageAttachment {
    pub mime_type: String,
    pub data_base64: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AcpSessionOptions {
    pub extra_meta: Option<serde_json::Map<String, serde_json::Value>>,
}

impl AcpSessionOptions {
    pub fn is_empty(&self) -> bool {
        self.extra_meta.as_ref().is_none_or(|m| m.is_empty())
    }

    pub fn with_claude_extra_arg(
        mut self,
        key: impl Into<String>,
        value: serde_json::Value,
    ) -> Self {
        let meta = self.extra_meta.get_or_insert_with(serde_json::Map::new);
        let mut extra_args = serde_json::Map::new();
        let mut options = serde_json::Map::new();
        let mut claude = serde_json::Map::new();

        if let Some(serde_json::Value::Object(existing_claude)) = meta.remove("claudeCode") {
            claude = existing_claude;
            if let Some(serde_json::Value::Object(existing_options)) = claude.remove("options") {
                options = existing_options;
                if let Some(serde_json::Value::Object(existing_extra)) = options.remove("extraArgs")
                {
                    extra_args = existing_extra;
                }
            }
        }

        extra_args.insert(key.into(), value);
        options.insert(
            "extraArgs".to_string(),
            serde_json::Value::Object(extra_args),
        );
        claude.insert("options".to_string(), serde_json::Value::Object(options));
        meta.insert("claudeCode".to_string(), serde_json::Value::Object(claude));
        self
    }
}

/// Transport-agnostic error returned by [`AgentDriver`] and [`AgentDriverFactory`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AgentDriverError {
    #[error("failed to spawn agent driver: {0}")]
    SpawnFailed(String),
    #[error("agent driver terminated: {0}")]
    Terminated(String),
    #[error("agent driver operation timed out")]
    Timeout,
    #[error("agent driver transport error: {0}")]
    Transport(String),
    #[error("agent driver protocol error: {0}")]
    Protocol(String),
    #[error("unsupported agent driver operation: {0}")]
    Unsupported(String),
}

impl From<std::io::Error> for AgentDriverError {
    fn from(err: std::io::Error) -> Self {
        Self::SpawnFailed(err.to_string())
    }
}

struct RedactedEnvPairs<'a>(&'a [(String, String)]);

impl std::fmt::Debug for RedactedEnvPairs<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut map = f.debug_map();
        for (key, _) in self.0 {
            map.entry(key, &"[REDACTED]");
        }
        map.finish()
    }
}

/// Transport-agnostic launch configuration for spawning an ACP [`AgentDriver`].
#[derive(Clone, PartialEq, Eq)]
pub struct AcpSpawnConfig {
    pub command: String,
    pub args: Vec<String>,
    pub cwd: Option<PathBuf>,
    pub auth_method: Option<String>,
    pub env: Vec<(String, String)>,
    pub env_remove: Vec<String>,
}

impl std::fmt::Debug for AcpSpawnConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AcpSpawnConfig")
            .field("command", &self.command)
            .field("args", &self.args)
            .field("cwd", &self.cwd)
            .field("auth_method", &self.auth_method)
            .field("env", &RedactedEnvPairs(&self.env))
            .field("env_remove", &self.env_remove)
            .finish()
    }
}

impl AcpSpawnConfig {
    pub fn new(
        command: impl Into<String>,
        args: impl IntoIterator<Item = impl Into<String>>,
    ) -> Self {
        Self {
            command: command.into(),
            args: args.into_iter().map(Into::into).collect(),
            cwd: None,
            auth_method: None,
            env: Vec::new(),
            env_remove: Vec::new(),
        }
    }

    pub fn with_cwd(mut self, cwd: impl Into<PathBuf>) -> Self {
        self.cwd = Some(cwd.into());
        self
    }

    pub fn with_auth_method(mut self, auth_method: impl Into<String>) -> Self {
        self.auth_method = Some(auth_method.into());
        self
    }

    pub fn with_env(mut self, env: impl IntoIterator<Item = (String, String)>) -> Self {
        self.env.extend(env);
        self
    }

    pub fn without_env(mut self, key: impl Into<String>) -> Self {
        self.env_remove.push(key.into());
        self
    }
}

/// Pluggable agent backend SPI speaking ACP v1.
#[async_trait]
pub trait AgentDriver: Send + Sync {
    fn is_running(&self) -> bool;

    async fn initialize(&self) -> Result<AcpInitializeResult, AgentDriverError>;

    async fn authenticate(&self, method_id: &str) -> Result<(), AgentDriverError>;

    async fn new_session(
        &self,
        cwd: &Path,
        system_prompt_append: Option<&str>,
    ) -> Result<AcpSessionInfo, AgentDriverError>;

    async fn new_session_with_mcp(
        &self,
        cwd: &Path,
        system_prompt_append: Option<&str>,
        mcp_servers: &[AcpMcpServer],
    ) -> Result<AcpSessionInfo, AgentDriverError> {
        let _ = mcp_servers;
        self.new_session(cwd, system_prompt_append).await
    }

    async fn new_session_with_options(
        &self,
        cwd: &Path,
        system_prompt_append: Option<&str>,
        mcp_servers: &[AcpMcpServer],
        options: &AcpSessionOptions,
    ) -> Result<AcpSessionInfo, AgentDriverError> {
        let _ = options;
        self.new_session_with_mcp(cwd, system_prompt_append, mcp_servers)
            .await
    }

    async fn list_sessions(
        &self,
        _cwd: Option<&Path>,
    ) -> Result<Vec<AcpSessionSummary>, AgentDriverError> {
        Err(AgentDriverError::Unsupported(
            "list_sessions not supported by this driver".into(),
        ))
    }

    async fn load_session(
        &self,
        _session_id: &str,
        _cwd: &Path,
        _mcp_servers: &[AcpMcpServer],
    ) -> Result<AcpSessionInfo, AgentDriverError> {
        Err(AgentDriverError::Unsupported(
            "load_session not supported by this driver".into(),
        ))
    }

    async fn load_session_with_options(
        &self,
        session_id: &str,
        cwd: &Path,
        mcp_servers: &[AcpMcpServer],
        options: &AcpSessionOptions,
    ) -> Result<AcpSessionInfo, AgentDriverError> {
        let _ = options;
        self.load_session(session_id, cwd, mcp_servers).await
    }

    async fn resume_session(
        &self,
        _session_id: &str,
        _cwd: &Path,
        _mcp_servers: &[AcpMcpServer],
    ) -> Result<AcpSessionInfo, AgentDriverError> {
        Err(AgentDriverError::Unsupported(
            "resume_session not supported by this driver".into(),
        ))
    }

    async fn resume_session_with_options(
        &self,
        session_id: &str,
        cwd: &Path,
        mcp_servers: &[AcpMcpServer],
        options: &AcpSessionOptions,
    ) -> Result<AcpSessionInfo, AgentDriverError> {
        let _ = options;
        self.resume_session(session_id, cwd, mcp_servers).await
    }

    async fn fork_session(
        &self,
        _session_id: &str,
        _cwd: &Path,
        _mcp_servers: &[AcpMcpServer],
    ) -> Result<AcpSessionInfo, AgentDriverError> {
        Err(AgentDriverError::Unsupported(
            "fork_session not supported by this driver".into(),
        ))
    }

    async fn fork_session_with_options(
        &self,
        session_id: &str,
        cwd: &Path,
        mcp_servers: &[AcpMcpServer],
        options: &AcpSessionOptions,
    ) -> Result<AcpSessionInfo, AgentDriverError> {
        let _ = options;
        self.fork_session(session_id, cwd, mcp_servers).await
    }

    async fn send_prompt(
        &self,
        session_id: &str,
        prompt: &str,
    ) -> Result<mpsc::UnboundedReceiver<DriverEvent>, AgentDriverError>;

    async fn respond_permission(
        &self,
        request_id: serde_json::Value,
        option_id: Option<&str>,
    ) -> Result<(), AgentDriverError>;

    async fn cancel_session(&self, session_id: &str) -> Result<(), AgentDriverError>;

    async fn close_session(&self, session_id: &str) -> Result<(), AgentDriverError>;

    fn recent_stderr(&self) -> Vec<String> {
        Vec::new()
    }

    fn exit_status(&self) -> Option<String> {
        None
    }

    fn subscribe_session(&self, _session_id: &str) -> mpsc::UnboundedReceiver<DriverEvent> {
        let (_tx, rx) = mpsc::unbounded_channel();
        rx
    }

    async fn alias_session(&self, _alias_session_id: &str, _target_session_id: &str) -> bool {
        false
    }

    async fn submit_prompt(
        &self,
        _session_id: &str,
        _prompt: &str,
    ) -> Result<(), AgentDriverError> {
        Err(AgentDriverError::Unsupported(
            "submit_prompt not supported by this driver".into(),
        ))
    }

    async fn submit_prompt_with_images(
        &self,
        session_id: &str,
        prompt: &str,
        images: &[AcpImageAttachment],
    ) -> Result<(), AgentDriverError> {
        if images.is_empty() {
            return self.submit_prompt(session_id, prompt).await;
        }
        Err(AgentDriverError::Unsupported(
            "image prompts not supported by this driver".into(),
        ))
    }

    async fn set_session_model(
        &self,
        _session_id: &str,
        _model_id: &str,
    ) -> Result<(), AgentDriverError> {
        Err(AgentDriverError::Unsupported("not supported".into()))
    }

    async fn set_session_mode(
        &self,
        _session_id: &str,
        _mode_id: &str,
    ) -> Result<(), AgentDriverError> {
        Err(AgentDriverError::Unsupported("not supported".into()))
    }

    async fn set_config_option(
        &self,
        _session_id: &str,
        _config_id: &str,
        _value: &str,
    ) -> Result<Vec<AcpConfigOption>, AgentDriverError> {
        Err(AgentDriverError::Unsupported("not supported".into()))
    }

    async fn shutdown(&self) -> Result<(), AgentDriverError>;
}

/// Segregated lifecycle port for ACP agent process status, handshake, auth, and shutdown.
#[async_trait]
pub trait AgentLifecycle: Send + Sync {
    fn is_running(&self) -> bool;

    async fn initialize(&self) -> Result<AcpInitializeResult, AgentDriverError>;

    async fn authenticate(&self, method_id: &str) -> Result<(), AgentDriverError>;

    fn recent_stderr(&self) -> Vec<String> {
        Vec::new()
    }

    fn exit_status(&self) -> Option<String> {
        None
    }

    async fn shutdown(&self) -> Result<(), AgentDriverError>;
}

/// Segregated session management port for creating, listing, loading, resuming, and closing sessions.
#[async_trait]
pub trait SessionStore: Send + Sync {
    async fn new_session(
        &self,
        cwd: &Path,
        system_prompt_append: Option<&str>,
    ) -> Result<AcpSessionInfo, AgentDriverError>;

    async fn new_session_with_mcp(
        &self,
        cwd: &Path,
        system_prompt_append: Option<&str>,
        mcp_servers: &[AcpMcpServer],
    ) -> Result<AcpSessionInfo, AgentDriverError>;

    async fn list_sessions(
        &self,
        cwd: Option<&Path>,
    ) -> Result<Vec<AcpSessionSummary>, AgentDriverError>;

    async fn load_session(
        &self,
        session_id: &str,
        cwd: &Path,
        mcp_servers: &[AcpMcpServer],
    ) -> Result<AcpSessionInfo, AgentDriverError>;

    async fn resume_session(
        &self,
        session_id: &str,
        cwd: &Path,
        mcp_servers: &[AcpMcpServer],
    ) -> Result<AcpSessionInfo, AgentDriverError>;

    async fn fork_session(
        &self,
        session_id: &str,
        cwd: &Path,
        mcp_servers: &[AcpMcpServer],
    ) -> Result<AcpSessionInfo, AgentDriverError>;

    async fn cancel_session(&self, session_id: &str) -> Result<(), AgentDriverError>;

    async fn close_session(&self, session_id: &str) -> Result<(), AgentDriverError>;
}

/// Segregated prompt execution port for streaming updates, submitting turns, and replying to permissions.
#[async_trait]
pub trait PromptExecutor: Send + Sync {
    async fn send_prompt(
        &self,
        session_id: &str,
        prompt: &str,
    ) -> Result<mpsc::UnboundedReceiver<DriverEvent>, AgentDriverError>;

    async fn respond_permission(
        &self,
        request_id: serde_json::Value,
        option_id: Option<&str>,
    ) -> Result<(), AgentDriverError>;

    fn subscribe_session(&self, session_id: &str) -> mpsc::UnboundedReceiver<DriverEvent>;

    async fn submit_prompt(&self, session_id: &str, prompt: &str) -> Result<(), AgentDriverError>;

    async fn submit_prompt_with_images(
        &self,
        session_id: &str,
        prompt: &str,
        images: &[AcpImageAttachment],
    ) -> Result<(), AgentDriverError>;
}

/// Segregated runtime configuration port for switching session model, mode, and config options.
#[async_trait]
pub trait SessionConfigurator: Send + Sync {
    async fn set_session_model(
        &self,
        session_id: &str,
        model_id: &str,
    ) -> Result<(), AgentDriverError>;

    async fn set_session_mode(
        &self,
        session_id: &str,
        mode_id: &str,
    ) -> Result<(), AgentDriverError>;

    async fn set_config_option(
        &self,
        session_id: &str,
        config_id: &str,
        value: &str,
    ) -> Result<Vec<AcpConfigOption>, AgentDriverError>;
}

#[async_trait]
impl<T: AgentDriver + ?Sized> AgentLifecycle for T {
    fn is_running(&self) -> bool {
        AgentDriver::is_running(self)
    }

    async fn initialize(&self) -> Result<AcpInitializeResult, AgentDriverError> {
        AgentDriver::initialize(self).await
    }

    async fn authenticate(&self, method_id: &str) -> Result<(), AgentDriverError> {
        AgentDriver::authenticate(self, method_id).await
    }

    fn recent_stderr(&self) -> Vec<String> {
        AgentDriver::recent_stderr(self)
    }

    fn exit_status(&self) -> Option<String> {
        AgentDriver::exit_status(self)
    }

    async fn shutdown(&self) -> Result<(), AgentDriverError> {
        AgentDriver::shutdown(self).await
    }
}

#[async_trait]
impl<T: AgentDriver + ?Sized> SessionStore for T {
    async fn new_session(
        &self,
        cwd: &Path,
        system_prompt_append: Option<&str>,
    ) -> Result<AcpSessionInfo, AgentDriverError> {
        AgentDriver::new_session(self, cwd, system_prompt_append).await
    }

    async fn new_session_with_mcp(
        &self,
        cwd: &Path,
        system_prompt_append: Option<&str>,
        mcp_servers: &[AcpMcpServer],
    ) -> Result<AcpSessionInfo, AgentDriverError> {
        AgentDriver::new_session_with_mcp(self, cwd, system_prompt_append, mcp_servers).await
    }

    async fn list_sessions(
        &self,
        cwd: Option<&Path>,
    ) -> Result<Vec<AcpSessionSummary>, AgentDriverError> {
        AgentDriver::list_sessions(self, cwd).await
    }

    async fn load_session(
        &self,
        session_id: &str,
        cwd: &Path,
        mcp_servers: &[AcpMcpServer],
    ) -> Result<AcpSessionInfo, AgentDriverError> {
        AgentDriver::load_session(self, session_id, cwd, mcp_servers).await
    }

    async fn resume_session(
        &self,
        session_id: &str,
        cwd: &Path,
        mcp_servers: &[AcpMcpServer],
    ) -> Result<AcpSessionInfo, AgentDriverError> {
        AgentDriver::resume_session(self, session_id, cwd, mcp_servers).await
    }

    async fn fork_session(
        &self,
        session_id: &str,
        cwd: &Path,
        mcp_servers: &[AcpMcpServer],
    ) -> Result<AcpSessionInfo, AgentDriverError> {
        AgentDriver::fork_session(self, session_id, cwd, mcp_servers).await
    }

    async fn cancel_session(&self, session_id: &str) -> Result<(), AgentDriverError> {
        AgentDriver::cancel_session(self, session_id).await
    }

    async fn close_session(&self, session_id: &str) -> Result<(), AgentDriverError> {
        AgentDriver::close_session(self, session_id).await
    }
}

#[async_trait]
impl<T: AgentDriver + ?Sized> PromptExecutor for T {
    async fn send_prompt(
        &self,
        session_id: &str,
        prompt: &str,
    ) -> Result<mpsc::UnboundedReceiver<DriverEvent>, AgentDriverError> {
        AgentDriver::send_prompt(self, session_id, prompt).await
    }

    async fn respond_permission(
        &self,
        request_id: serde_json::Value,
        option_id: Option<&str>,
    ) -> Result<(), AgentDriverError> {
        AgentDriver::respond_permission(self, request_id, option_id).await
    }

    fn subscribe_session(&self, session_id: &str) -> mpsc::UnboundedReceiver<DriverEvent> {
        AgentDriver::subscribe_session(self, session_id)
    }

    async fn submit_prompt(&self, session_id: &str, prompt: &str) -> Result<(), AgentDriverError> {
        AgentDriver::submit_prompt(self, session_id, prompt).await
    }

    async fn submit_prompt_with_images(
        &self,
        session_id: &str,
        prompt: &str,
        images: &[AcpImageAttachment],
    ) -> Result<(), AgentDriverError> {
        AgentDriver::submit_prompt_with_images(self, session_id, prompt, images).await
    }
}

#[async_trait]
impl<T: AgentDriver + ?Sized> SessionConfigurator for T {
    async fn set_session_model(
        &self,
        session_id: &str,
        model_id: &str,
    ) -> Result<(), AgentDriverError> {
        AgentDriver::set_session_model(self, session_id, model_id).await
    }

    async fn set_session_mode(
        &self,
        session_id: &str,
        mode_id: &str,
    ) -> Result<(), AgentDriverError> {
        AgentDriver::set_session_mode(self, session_id, mode_id).await
    }

    async fn set_config_option(
        &self,
        session_id: &str,
        config_id: &str,
        value: &str,
    ) -> Result<Vec<AcpConfigOption>, AgentDriverError> {
        AgentDriver::set_config_option(self, session_id, config_id, value).await
    }
}

/// Outbound factory port for spawning and handshaking live [`AgentDriver`] instances.
#[async_trait]
pub trait AgentDriverFactory: Send + Sync {
    async fn spawn(
        &self,
        config: &AcpSpawnConfig,
    ) -> Result<Arc<dyn AgentDriver>, AgentDriverError>;

    /// Spawns a driver, runs ACP `initialize`, and optionally runs `authenticate` when configured.
    /// Shuts down the driver before returning on handshake/auth failure.
    async fn spawn_initialized(
        &self,
        config: &AcpSpawnConfig,
    ) -> Result<Arc<dyn AgentDriver>, AgentDriverError> {
        let driver = self.spawn(config).await?;
        if let Err(err) = driver.initialize().await {
            let _ = driver.shutdown().await;
            return Err(err);
        }
        if let Some(method) = config.auth_method.as_deref().filter(|m| !m.is_empty()) {
            if let Err(err) = driver.authenticate(method).await {
                let _ = driver.shutdown().await;
                return Err(err);
            }
        }
        Ok(driver)
    }
}
