use std::path::Path;

use tokio::sync::mpsc;

use crate::mcp::{filter_supported_mcp_servers, AcpMcpServer};

use super::lock;
use super::parser::{
    parse_config_options_result, parse_session_info, parse_session_info_with_fallback,
    parse_session_list_result,
};
use super::protocol::{
    AcpConfigOption, AcpSessionInfo, AcpSessionSummary, DriverEvent, JsonRpcMessage,
    JsonRpcNotification, StdioRunnerError, JSONRPC_VERSION,
};
use super::AcpStdioDriver;

impl AcpStdioDriver {
    fn filter_mcp_servers(&self, mcp_servers: &[AcpMcpServer]) -> Vec<AcpMcpServer> {
        let caps = *lock(&self.mcp_capabilities);
        filter_supported_mcp_servers(mcp_servers, caps.as_ref())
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
        let cwd_str = cwd.as_ref().to_string_lossy().into_owned();
        let filtered_mcp = self.filter_mcp_servers(mcp_servers);
        let mut params = serde_json::json!({
            "cwd": cwd_str,
            "mcpServers": filtered_mcp,
        });
        if let Some(append) = system_prompt_append.filter(|s| !s.is_empty()) {
            if let Some(obj) = params.as_object_mut() {
                obj.insert(
                    "_meta".to_string(),
                    serde_json::json!({
                        "antigravity": {
                            "systemPrompt": {
                                "append": append,
                            }
                        }
                    }),
                );
            }
        }
        let result = self.rpc_call("session/new", Some(params)).await?;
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
        let result = self.rpc_call("session/list", Some(params)).await?;
        parse_session_list_result(&result)
    }

    pub async fn load_session(
        &self,
        session_id: &str,
        cwd: impl AsRef<Path>,
        mcp_servers: &[AcpMcpServer],
    ) -> Result<AcpSessionInfo, StdioRunnerError> {
        let temp_rx = {
            let mut state = lock(&self.persistent_state);
            if !state.sinks.contains_key(session_id) {
                let (tx, rx) = mpsc::unbounded_channel();
                state.sinks.insert(session_id.to_string(), tx.clone());
                Some((tx, rx))
            } else {
                None
            }
        };
        let filtered_mcp = self.filter_mcp_servers(mcp_servers);
        let params = serde_json::json!({
            "sessionId": session_id,
            "cwd": cwd.as_ref().to_string_lossy(),
            "mcpServers": filtered_mcp,
        });
        let rpc_res = self.rpc_call("session/load", Some(params)).await;
        if let Some((tx, mut rx)) = temp_rx {
            let mut state = lock(&self.persistent_state);
            if state
                .sinks
                .get(session_id)
                .is_some_and(|existing| existing.same_channel(&tx))
            {
                state.sinks.remove(session_id);
            }
            drop(tx);
            let queue = state.early_events.entry(session_id.to_string()).or_default();
            while let Ok(ev) = rx.try_recv() {
                queue.push_back(ev);
            }
        }
        let result = rpc_res?;
        parse_session_info_with_fallback(&result, Some(session_id))
    }

    pub async fn resume_session(
        &self,
        session_id: &str,
        cwd: impl AsRef<Path>,
        mcp_servers: &[AcpMcpServer],
    ) -> Result<AcpSessionInfo, StdioRunnerError> {
        let filtered_mcp = self.filter_mcp_servers(mcp_servers);
        let params = serde_json::json!({
            "sessionId": session_id,
            "cwd": cwd.as_ref().to_string_lossy(),
            "mcpServers": filtered_mcp,
        });
        let result = self.rpc_call("session/resume", Some(params)).await?;
        parse_session_info_with_fallback(&result, Some(session_id))
    }

    pub fn subscribe_session(&self, session_id: &str) -> mpsc::UnboundedReceiver<DriverEvent> {
        let (tx, rx) = mpsc::unbounded_channel();
        loop {
            let buffered = {
                let sender_guard = lock(&self.sender);
                if sender_guard.is_none() {
                    return rx;
                }
                let mut state = lock(&self.persistent_state);
                match state.early_events.remove(session_id) {
                    Some(events) if !events.is_empty() => events,
                    _ => {
                        state.sinks.insert(session_id.to_string(), tx);
                        return rx;
                    }
                }
            };
            for event in buffered {
                let _ = tx.send(event);
            }
        }
    }

    pub async fn cancel_session(&self, session_id: &str) -> Result<(), StdioRunnerError> {
        let sender = self.current_sender().await?;
        let notification = JsonRpcMessage::Notification(JsonRpcNotification {
            jsonrpc: JSONRPC_VERSION.to_string(),
            method: "session/cancel".to_string(),
            params: Some(serde_json::json!({ "sessionId": session_id })),
        });
        sender
            .send(notification)
            .await
            .map_err(|_| StdioRunnerError::CommunicationError("agent input channel closed".into()))
    }

    pub async fn close_session(&self, session_id: &str) -> Result<(), StdioRunnerError> {
        let params = serde_json::json!({ "sessionId": session_id });
        let res = self.rpc_call("session/close", Some(params)).await;
        {
            let mut state = lock(&self.persistent_state);
            state.sinks.remove(session_id);
            state.early_events.remove(session_id);
        }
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
        self.rpc_call("session/set_model", Some(params)).await?;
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
        self.rpc_call("session/set_mode", Some(params)).await?;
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
            .rpc_call("session/set_config_option", Some(params))
            .await?;
        parse_config_options_result(&result)
    }
}
