use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use crate::mcp::{filter_supported_mcp_servers, AcpMcpCapabilities, AcpMcpServer};

use super::lock;
use super::parser::{
    build_prompt_completed, parse_config_options_result, parse_initialize_result,
    parse_session_info, parse_session_info_with_fallback, parse_session_list_result,
};
use super::process::{StdioProcessConfig, StdioProcessRunner};
use super::protocol::{
    AcpConfigOption, AcpImageAttachment, AcpInitializeResult, AcpSessionInfo, AcpSessionOptions,
    AcpSessionSummary, AcpSpawnConfig, AgentDriver, AgentDriverError, AgentDriverFactory,
    DriverEvent, JsonRpcMessage, JsonRpcRequest, StdioRunnerError, JSONRPC_VERSION,
};
use super::provider_ext::{default_provider_extension, merge_session_meta};
use super::pump::{pump, track_task_if_open};
#[cfg(test)]
pub(super) use super::rpc_client::{format_stderr_snippet, format_terminated_detail};
use super::rpc_client::{JsonRpcTransport, RpcClient};
use super::session_router::SessionRouter;

const SHUTDOWN_GRACE: Duration = Duration::from_secs(2);

/// AgentDriver over an ACP v1 child process or injected JSON-RPC transport.
/// Must be constructed inside a tokio runtime.
pub struct AcpStdioDriver {
    rpc: Arc<RpcClient>,
    router: SessionRouter,
    mcp_capabilities: Mutex<Option<AcpMcpCapabilities>>,
    pump_handle: Mutex<Option<JoinHandle<()>>>,
    background_tasks: Arc<Mutex<Vec<JoinHandle<()>>>>,
    shutdown_lock: tokio::sync::Mutex<()>,
}

impl AcpStdioDriver {
    pub fn new(runner: StdioProcessRunner) -> Self {
        Self::from_transport(runner)
    }

    pub fn from_transport<T: JsonRpcTransport + 'static>(mut transport: T) -> Self {
        let messages = transport
            .take_incoming()
            .unwrap_or_else(|| mpsc::channel(1).1);
        let sender = Arc::new(Mutex::new(transport.sender()));
        let transport: Arc<dyn JsonRpcTransport> = Arc::new(transport);
        let rpc = Arc::new(RpcClient::new(transport, sender));
        let router = SessionRouter::new();
        let background_tasks = Arc::new(Mutex::new(Vec::new()));

        let pump_handle = tokio::spawn(pump(
            messages,
            Arc::downgrade(&rpc),
            router.clone(),
            Arc::clone(&background_tasks),
        ));

        Self {
            rpc,
            router,
            mcp_capabilities: Mutex::new(None),
            pump_handle: Mutex::new(Some(pump_handle)),
            background_tasks,
            shutdown_lock: tokio::sync::Mutex::new(()),
        }
    }

    #[cfg(test)]
    pub(super) fn pending_rpc_count(&self) -> usize {
        self.rpc.pending_count()
    }

    #[cfg(test)]
    pub(super) fn temp_load_count(&self) -> usize {
        self.router.temp_load_count()
    }

    #[cfg(test)]
    pub(super) fn has_persistent_sink(&self, session_id: &str) -> bool {
        self.router.has_persistent_sink(session_id)
    }

    #[cfg(test)]
    pub(super) fn has_prompt_sink(&self, session_id: &str) -> bool {
        self.router.has_prompt_sink(session_id)
    }

    #[cfg(test)]
    pub(super) fn background_task_count(&self) -> usize {
        lock(&self.background_tasks).len()
    }

    fn abort_background_tasks(&self) {
        if let Some(handle) = lock(&self.pump_handle).take() {
            handle.abort();
        }
        for handle in lock(&self.background_tasks).drain(..) {
            handle.abort();
        }
        self.rpc.transport().abort_tasks();
    }

    pub fn is_running(&self) -> bool {
        self.rpc.transport().is_running()
    }

    pub fn recent_stderr(&self) -> Vec<String> {
        self.rpc.transport().recent_stderr()
    }

    pub fn exit_status(&self) -> Option<String> {
        self.rpc.transport().exit_status_summary()
    }

    fn filter_mcp_servers(&self, mcp_servers: &[AcpMcpServer]) -> Vec<AcpMcpServer> {
        let caps = *lock(&self.mcp_capabilities);
        filter_supported_mcp_servers(mcp_servers, caps.as_ref())
    }

    pub async fn initialize(&self) -> Result<AcpInitializeResult, StdioRunnerError> {
        let params = serde_json::json!({
            "protocolVersion": 1,
            "clientCapabilities": {},
            "clientInfo": {
                "name": "grein",
                "version": env!("CARGO_PKG_VERSION"),
            }
        });
        let result = self.rpc.call("initialize", Some(params)).await?;
        let parsed = parse_initialize_result(&result)?;
        *lock(&self.mcp_capabilities) = parsed.mcp_capabilities;
        Ok(parsed)
    }

    pub async fn authenticate(&self, method_id: &str) -> Result<(), StdioRunnerError> {
        let params = serde_json::json!({ "methodId": method_id });
        self.rpc.call("authenticate", Some(params)).await?;
        Ok(())
    }

    pub async fn new_session(
        &self,
        cwd: impl AsRef<Path>,
        system_prompt_append: Option<&str>,
    ) -> Result<AcpSessionInfo, StdioRunnerError> {
        self.new_session_with_mcp(cwd, system_prompt_append, &[])
            .await
    }

    pub async fn new_session_with_mcp(
        &self,
        cwd: impl AsRef<Path>,
        system_prompt_append: Option<&str>,
        mcp_servers: &[AcpMcpServer],
    ) -> Result<AcpSessionInfo, StdioRunnerError> {
        self.new_session_with_options(
            cwd,
            system_prompt_append,
            mcp_servers,
            &AcpSessionOptions::default(),
        )
        .await
    }

    pub async fn new_session_with_options(
        &self,
        cwd: impl AsRef<Path>,
        system_prompt_append: Option<&str>,
        mcp_servers: &[AcpMcpServer],
        options: &AcpSessionOptions,
    ) -> Result<AcpSessionInfo, StdioRunnerError> {
        let cwd_str = cwd.as_ref().to_string_lossy().into_owned();
        let filtered_mcp = self.filter_mcp_servers(mcp_servers);
        let mut params = serde_json::json!({
            "cwd": cwd_str,
            "mcpServers": filtered_mcp,
        });
        if let Some(append) = system_prompt_append.filter(|s| !s.is_empty()) {
            default_provider_extension().attach_system_prompt_append(&mut params, append);
        }
        if let Some(meta) = options.extra_meta.as_ref().filter(|m| !m.is_empty()) {
            merge_session_meta(&mut params, meta);
        }
        let result = self.rpc.call("session/new", Some(params)).await?;
        parse_session_info(&result)
    }

    pub async fn list_sessions(
        &self,
        cwd: Option<&Path>,
    ) -> Result<Vec<AcpSessionSummary>, StdioRunnerError> {
        let params = match cwd {
            Some(dir) => serde_json::json!({ "cwd": dir.to_string_lossy() }),
            None => serde_json::json!({}),
        };
        let result = self.rpc.call("session/list", Some(params)).await?;
        parse_session_list_result(&result)
    }

    pub async fn load_session(
        &self,
        session_id: &str,
        cwd: impl AsRef<Path>,
        mcp_servers: &[AcpMcpServer],
    ) -> Result<AcpSessionInfo, StdioRunnerError> {
        self.load_session_with_options(session_id, cwd, mcp_servers, &AcpSessionOptions::default())
            .await
    }

    pub async fn load_session_with_options(
        &self,
        session_id: &str,
        cwd: impl AsRef<Path>,
        mcp_servers: &[AcpMcpServer],
        options: &AcpSessionOptions,
    ) -> Result<AcpSessionInfo, StdioRunnerError> {
        struct TempLoadSinkGuard<'a> {
            router: &'a SessionRouter,
            session_id: &'a str,
            temp: Option<u64>,
        }
        impl TempLoadSinkGuard<'_> {
            fn finish(&mut self) {
                let temp = self.temp.take();
                self.router.finish_temp_load_sink(self.session_id, temp);
            }
            fn discard(&mut self) {
                let temp = self.temp.take();
                self.router.discard_temp_load_sink(self.session_id, temp);
            }
        }
        impl Drop for TempLoadSinkGuard<'_> {
            fn drop(&mut self) {
                if let Some(temp) = self.temp.take() {
                    self.router
                        .discard_temp_load_sink(self.session_id, Some(temp));
                }
            }
        }

        let mut temp_guard = TempLoadSinkGuard {
            router: &self.router,
            session_id,
            temp: self.router.register_temp_load_sink(session_id),
        };
        let filtered_mcp = self.filter_mcp_servers(mcp_servers);
        let mut params = serde_json::json!({
            "sessionId": session_id,
            "cwd": cwd.as_ref().to_string_lossy(),
            "mcpServers": filtered_mcp,
        });
        if let Some(meta) = options.extra_meta.as_ref().filter(|m| !m.is_empty()) {
            merge_session_meta(&mut params, meta);
        }
        let rpc_res = self.rpc.call("session/load", Some(params)).await;
        match rpc_res {
            Ok(result) => {
                temp_guard.finish();
                parse_session_info_with_fallback(&result, Some(session_id))
            }
            Err(err) => {
                temp_guard.discard();
                Err(err)
            }
        }
    }

    pub async fn resume_session(
        &self,
        session_id: &str,
        cwd: impl AsRef<Path>,
        mcp_servers: &[AcpMcpServer],
    ) -> Result<AcpSessionInfo, StdioRunnerError> {
        self.resume_session_with_options(
            session_id,
            cwd,
            mcp_servers,
            &AcpSessionOptions::default(),
        )
        .await
    }

    pub async fn resume_session_with_options(
        &self,
        session_id: &str,
        cwd: impl AsRef<Path>,
        mcp_servers: &[AcpMcpServer],
        options: &AcpSessionOptions,
    ) -> Result<AcpSessionInfo, StdioRunnerError> {
        let filtered_mcp = self.filter_mcp_servers(mcp_servers);
        let mut params = serde_json::json!({
            "sessionId": session_id,
            "cwd": cwd.as_ref().to_string_lossy(),
            "mcpServers": filtered_mcp,
        });
        if let Some(meta) = options.extra_meta.as_ref().filter(|m| !m.is_empty()) {
            merge_session_meta(&mut params, meta);
        }
        let result = self.rpc.call("session/resume", Some(params)).await?;
        parse_session_info_with_fallback(&result, Some(session_id))
    }

    pub async fn fork_session(
        &self,
        session_id: &str,
        cwd: impl AsRef<Path>,
        mcp_servers: &[AcpMcpServer],
    ) -> Result<AcpSessionInfo, StdioRunnerError> {
        self.fork_session_with_options(session_id, cwd, mcp_servers, &AcpSessionOptions::default())
            .await
    }

    pub async fn fork_session_with_options(
        &self,
        session_id: &str,
        cwd: impl AsRef<Path>,
        mcp_servers: &[AcpMcpServer],
        options: &AcpSessionOptions,
    ) -> Result<AcpSessionInfo, StdioRunnerError> {
        let filtered_mcp = self.filter_mcp_servers(mcp_servers);
        let mut params = serde_json::json!({
            "sessionId": session_id,
            "cwd": cwd.as_ref().to_string_lossy(),
            "mcpServers": filtered_mcp,
        });
        if let Some(meta) = options.extra_meta.as_ref().filter(|m| !m.is_empty()) {
            merge_session_meta(&mut params, meta);
        }
        let result = self.rpc.call("session/fork", Some(params)).await?;
        parse_session_info(&result)
    }

    pub fn subscribe_session(&self, session_id: &str) -> mpsc::UnboundedReceiver<DriverEvent> {
        self.router
            .subscribe_session(session_id, self.rpc.sender_handle())
    }

    pub fn alias_session(&self, alias_session_id: &str, target_session_id: &str) {
        self.router
            .alias_session(alias_session_id, target_session_id);
    }

    pub async fn cancel_session(&self, session_id: &str) -> Result<(), StdioRunnerError> {
        self.rpc
            .send_notification(
                "session/cancel",
                Some(serde_json::json!({ "sessionId": session_id })),
            )
            .await
    }

    pub async fn close_session(&self, session_id: &str) -> Result<(), StdioRunnerError> {
        struct RemoveOnDrop<'a>(&'a SessionRouter, &'a str);
        impl Drop for RemoveOnDrop<'_> {
            fn drop(&mut self) {
                self.0.remove_session(self.1);
            }
        }
        let _remove_guard = RemoveOnDrop(&self.router, session_id);
        let params = serde_json::json!({ "sessionId": session_id });
        let res = self.rpc.call("session/close", Some(params)).await;
        res?;
        Ok(())
    }

    pub async fn set_session_model(
        &self,
        session_id: &str,
        model_id: &str,
    ) -> Result<(), StdioRunnerError> {
        let params = serde_json::json!({
            "sessionId": session_id,
            "modelId": model_id,
        });
        self.rpc.call("session/set_model", Some(params)).await?;
        Ok(())
    }

    pub async fn set_session_mode(
        &self,
        session_id: &str,
        mode_id: &str,
    ) -> Result<(), StdioRunnerError> {
        let params = serde_json::json!({
            "sessionId": session_id,
            "modeId": mode_id,
        });
        self.rpc.call("session/set_mode", Some(params)).await?;
        Ok(())
    }

    pub async fn set_config_option(
        &self,
        session_id: &str,
        config_id: &str,
        value: &str,
    ) -> Result<Vec<AcpConfigOption>, StdioRunnerError> {
        let params = serde_json::json!({
            "sessionId": session_id,
            "configId": config_id,
            "value": value,
        });
        let result = self
            .rpc
            .call("session/set_config_option", Some(params))
            .await?;
        parse_config_options_result(&result)
    }

    pub async fn submit_prompt(
        &self,
        session_id: &str,
        prompt: &str,
    ) -> Result<(), StdioRunnerError> {
        self.submit_prompt_with_images(session_id, prompt, &[])
            .await
    }

    pub async fn submit_prompt_with_images(
        &self,
        session_id: &str,
        prompt: &str,
        images: &[AcpImageAttachment],
    ) -> Result<(), StdioRunnerError> {
        let mut blocks = Vec::with_capacity(images.len() + 1);
        if !prompt.is_empty() || images.is_empty() {
            blocks.push(serde_json::json!({
                "type": "text",
                "text": prompt,
            }));
        }
        for image in images {
            blocks.push(serde_json::json!({
                "type": "image",
                "data": image.data_base64,
                "mimeType": image.mime_type,
            }));
        }
        let params = serde_json::json!({
            "sessionId": session_id,
            "prompt": blocks,
        });
        let _active_prompt = self.router.enter_active_prompt(session_id);
        self.rpc
            .call_with_session("session/prompt", Some(params), Some(session_id.to_string()))
            .await?;
        Ok(())
    }

    pub async fn send_prompt(
        &self,
        session_id: &str,
        prompt: &str,
    ) -> Result<mpsc::UnboundedReceiver<DriverEvent>, StdioRunnerError> {
        struct SendPromptGuard<'a> {
            rpc: &'a RpcClient,
            router: &'a SessionRouter,
            id: u64,
            session_id: &'a str,
            event_tx: &'a mpsc::UnboundedSender<DriverEvent>,
            armed: bool,
        }
        impl Drop for SendPromptGuard<'_> {
            fn drop(&mut self) {
                if self.armed {
                    self.rpc.remove_pending(self.id);
                    self.router
                        .remove_prompt_sink_if_same(self.session_id, self.event_tx);
                }
            }
        }

        let (event_tx, event_rx) = mpsc::unbounded_channel();
        let delivered = Arc::new(AtomicBool::new(false));
        let session_id_owned = session_id.to_string();
        let (sender, id, rpc_rx) = self
            .rpc
            .begin_call(
                None,
                Some((
                    session_id_owned.clone(),
                    event_tx.clone(),
                    Arc::clone(&delivered),
                )),
            )
            .await?;
        self.router
            .register_prompt_sink(&session_id_owned, event_tx.clone());
        let mut guard = SendPromptGuard {
            rpc: &self.rpc,
            router: &self.router,
            id,
            session_id: &session_id_owned,
            event_tx: &event_tx,
            armed: true,
        };

        let request = JsonRpcMessage::Request(JsonRpcRequest {
            jsonrpc: JSONRPC_VERSION.to_string(),
            id: serde_json::json!(id),
            method: "session/prompt".to_string(),
            params: Some(serde_json::json!({
                "sessionId": session_id,
                "prompt": [{"type": "text", "text": prompt}],
            })),
        });

        if sender.send(request).await.is_err() {
            guard.armed = false;
            self.rpc.remove_pending(id);
            self.router
                .remove_prompt_sink_if_same(&session_id_owned, &event_tx);
            return Err(self.rpc.send_failed_error().await);
        }

        guard.armed = false;
        drop(guard);
        let router_for_waiter = self.router.clone();
        let sid_for_waiter = session_id_owned.clone();
        let tx_for_waiter = event_tx.clone();
        let waiter = tokio::spawn(async move {
            let terminal_event = match rpc_rx.await {
                Ok(Ok(result)) => build_prompt_completed(&sid_for_waiter, &result),
                Ok(Err(message)) => DriverEvent::Error {
                    session_id: Some(sid_for_waiter.clone()),
                    message,
                },
                Err(_) => DriverEvent::Error {
                    session_id: Some(sid_for_waiter.clone()),
                    message: "agent process closed before completing prompt".to_string(),
                },
            };
            if !delivered.swap(true, Ordering::SeqCst) {
                let _ = tx_for_waiter.send(terminal_event);
            }
            router_for_waiter.remove_prompt_sink_if_same(&sid_for_waiter, &tx_for_waiter);
        });
        if !track_task_if_open(&self.background_tasks, &self.rpc, waiter) {
            self.router
                .remove_prompt_sink_if_same(&session_id_owned, &event_tx);
        }

        Ok(event_rx)
    }

    pub async fn respond_permission(
        &self,
        request_id: serde_json::Value,
        option_id: Option<&str>,
    ) -> Result<(), StdioRunnerError> {
        let result = match option_id {
            Some(opt) => serde_json::json!({
                "outcome": {
                    "outcome": "selected",
                    "optionId": opt,
                }
            }),
            None => serde_json::json!({
                "outcome": {
                    "outcome": "cancelled",
                }
            }),
        };
        self.rpc.send_response(request_id, result).await
    }

    pub async fn shutdown(&self) -> Result<(), StdioRunnerError> {
        self.rpc.mark_shut_down();
        self.rpc.clear_sender();
        self.router.clear();
        self.rpc.fail_pending_rpcs("driver is shut down");
        let _guard = self.shutdown_lock.lock().await;
        let res = match self.rpc.transport().terminate(SHUTDOWN_GRACE).await {
            Ok(()) => Ok(()),
            Err(StdioRunnerError::ProcessTerminated(_)) => Ok(()),
            Err(err) => Err(err),
        };
        self.abort_background_tasks();
        res
    }
}

impl Drop for AcpStdioDriver {
    fn drop(&mut self) {
        self.rpc.mark_shut_down();
        self.rpc.clear_sender();
        self.router.clear();
        self.rpc.fail_pending_rpcs("driver dropped");
        self.abort_background_tasks();
    }
}

#[async_trait]
impl AgentDriver for AcpStdioDriver {
    fn is_running(&self) -> bool {
        AcpStdioDriver::is_running(self)
    }

    async fn initialize(&self) -> Result<AcpInitializeResult, AgentDriverError> {
        Ok(AcpStdioDriver::initialize(self).await?)
    }

    async fn authenticate(&self, method_id: &str) -> Result<(), AgentDriverError> {
        Ok(AcpStdioDriver::authenticate(self, method_id).await?)
    }

    async fn new_session(
        &self,
        cwd: &Path,
        system_prompt_append: Option<&str>,
    ) -> Result<AcpSessionInfo, AgentDriverError> {
        Ok(AcpStdioDriver::new_session(self, cwd, system_prompt_append).await?)
    }

    async fn new_session_with_mcp(
        &self,
        cwd: &Path,
        system_prompt_append: Option<&str>,
        mcp_servers: &[AcpMcpServer],
    ) -> Result<AcpSessionInfo, AgentDriverError> {
        Ok(
            AcpStdioDriver::new_session_with_mcp(self, cwd, system_prompt_append, mcp_servers)
                .await?,
        )
    }

    async fn new_session_with_options(
        &self,
        cwd: &Path,
        system_prompt_append: Option<&str>,
        mcp_servers: &[AcpMcpServer],
        options: &AcpSessionOptions,
    ) -> Result<AcpSessionInfo, AgentDriverError> {
        Ok(AcpStdioDriver::new_session_with_options(
            self,
            cwd,
            system_prompt_append,
            mcp_servers,
            options,
        )
        .await?)
    }

    async fn list_sessions(
        &self,
        cwd: Option<&Path>,
    ) -> Result<Vec<AcpSessionSummary>, AgentDriverError> {
        Ok(AcpStdioDriver::list_sessions(self, cwd).await?)
    }

    async fn load_session(
        &self,
        session_id: &str,
        cwd: &Path,
        mcp_servers: &[AcpMcpServer],
    ) -> Result<AcpSessionInfo, AgentDriverError> {
        Ok(AcpStdioDriver::load_session(self, session_id, cwd, mcp_servers).await?)
    }

    async fn load_session_with_options(
        &self,
        session_id: &str,
        cwd: &Path,
        mcp_servers: &[AcpMcpServer],
        options: &AcpSessionOptions,
    ) -> Result<AcpSessionInfo, AgentDriverError> {
        Ok(
            AcpStdioDriver::load_session_with_options(self, session_id, cwd, mcp_servers, options)
                .await?,
        )
    }

    async fn resume_session(
        &self,
        session_id: &str,
        cwd: &Path,
        mcp_servers: &[AcpMcpServer],
    ) -> Result<AcpSessionInfo, AgentDriverError> {
        Ok(AcpStdioDriver::resume_session(self, session_id, cwd, mcp_servers).await?)
    }

    async fn resume_session_with_options(
        &self,
        session_id: &str,
        cwd: &Path,
        mcp_servers: &[AcpMcpServer],
        options: &AcpSessionOptions,
    ) -> Result<AcpSessionInfo, AgentDriverError> {
        Ok(
            AcpStdioDriver::resume_session_with_options(
                self,
                session_id,
                cwd,
                mcp_servers,
                options,
            )
            .await?,
        )
    }

    async fn fork_session(
        &self,
        session_id: &str,
        cwd: &Path,
        mcp_servers: &[AcpMcpServer],
    ) -> Result<AcpSessionInfo, AgentDriverError> {
        Ok(AcpStdioDriver::fork_session(self, session_id, cwd, mcp_servers).await?)
    }

    async fn fork_session_with_options(
        &self,
        session_id: &str,
        cwd: &Path,
        mcp_servers: &[AcpMcpServer],
        options: &AcpSessionOptions,
    ) -> Result<AcpSessionInfo, AgentDriverError> {
        Ok(
            AcpStdioDriver::fork_session_with_options(self, session_id, cwd, mcp_servers, options)
                .await?,
        )
    }

    async fn send_prompt(
        &self,
        session_id: &str,
        prompt: &str,
    ) -> Result<mpsc::UnboundedReceiver<DriverEvent>, AgentDriverError> {
        Ok(AcpStdioDriver::send_prompt(self, session_id, prompt).await?)
    }

    async fn respond_permission(
        &self,
        request_id: serde_json::Value,
        option_id: Option<&str>,
    ) -> Result<(), AgentDriverError> {
        Ok(AcpStdioDriver::respond_permission(self, request_id, option_id).await?)
    }

    async fn cancel_session(&self, session_id: &str) -> Result<(), AgentDriverError> {
        Ok(AcpStdioDriver::cancel_session(self, session_id).await?)
    }

    async fn close_session(&self, session_id: &str) -> Result<(), AgentDriverError> {
        Ok(AcpStdioDriver::close_session(self, session_id).await?)
    }

    fn recent_stderr(&self) -> Vec<String> {
        AcpStdioDriver::recent_stderr(self)
    }

    fn exit_status(&self) -> Option<String> {
        AcpStdioDriver::exit_status(self)
    }

    fn subscribe_session(&self, session_id: &str) -> mpsc::UnboundedReceiver<DriverEvent> {
        AcpStdioDriver::subscribe_session(self, session_id)
    }

    async fn alias_session(&self, alias_session_id: &str, target_session_id: &str) -> bool {
        AcpStdioDriver::alias_session(self, alias_session_id, target_session_id);
        true
    }

    async fn submit_prompt(&self, session_id: &str, prompt: &str) -> Result<(), AgentDriverError> {
        Ok(AcpStdioDriver::submit_prompt(self, session_id, prompt).await?)
    }

    async fn submit_prompt_with_images(
        &self,
        session_id: &str,
        prompt: &str,
        images: &[AcpImageAttachment],
    ) -> Result<(), AgentDriverError> {
        Ok(AcpStdioDriver::submit_prompt_with_images(self, session_id, prompt, images).await?)
    }

    async fn set_session_model(
        &self,
        session_id: &str,
        model_id: &str,
    ) -> Result<(), AgentDriverError> {
        Ok(AcpStdioDriver::set_session_model(self, session_id, model_id).await?)
    }

    async fn set_session_mode(
        &self,
        session_id: &str,
        mode_id: &str,
    ) -> Result<(), AgentDriverError> {
        Ok(AcpStdioDriver::set_session_mode(self, session_id, mode_id).await?)
    }

    async fn set_config_option(
        &self,
        session_id: &str,
        config_id: &str,
        value: &str,
    ) -> Result<Vec<AcpConfigOption>, AgentDriverError> {
        Ok(AcpStdioDriver::set_config_option(self, session_id, config_id, value).await?)
    }

    async fn shutdown(&self) -> Result<(), AgentDriverError> {
        Ok(AcpStdioDriver::shutdown(self).await?)
    }
}

/// [`AgentDriverFactory`] spawning [`AcpStdioDriver`] instances over child-process stdio.
#[derive(Debug, Default, Clone, Copy)]
pub struct StdioAgentDriverFactory;

impl StdioAgentDriverFactory {
    pub fn new() -> Self {
        Self
    }
}

#[async_trait]
impl AgentDriverFactory for StdioAgentDriverFactory {
    async fn spawn(
        &self,
        config: &AcpSpawnConfig,
    ) -> Result<Arc<dyn AgentDriver>, AgentDriverError> {
        let mut proc_cfg = StdioProcessConfig::new(&config.command, config.args.clone());
        if let Some(cwd) = &config.cwd {
            proc_cfg = proc_cfg.with_current_dir(cwd);
        }
        for key in &config.env_remove {
            proc_cfg = proc_cfg.without_env(key);
        }
        if !config.env.is_empty() {
            proc_cfg = proc_cfg.with_env(config.env.clone());
        }
        let runner = StdioProcessRunner::spawn(proc_cfg).await?;
        Ok(Arc::new(AcpStdioDriver::new(runner)))
    }
}
