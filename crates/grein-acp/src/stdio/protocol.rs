use serde::{Deserialize, Serialize};

pub use crate::driver::{
    AcpImageAttachment, AcpSpawnConfig, AgentDriver, AgentDriverError, AgentDriverFactory,
};
pub use crate::mcp::AcpMcpCapabilities;

pub(super) use crate::framing::JSONRPC_VERSION;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JsonRpcRequest {
    pub jsonrpc: String,
    pub id: serde_json::Value,
    pub method: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub params: Option<serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JsonRpcNotification {
    pub jsonrpc: String,
    pub method: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub params: Option<serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JsonRpcResponse {
    pub jsonrpc: String,
    pub id: serde_json::Value,
    pub result: serde_json::Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JsonRpcError {
    pub jsonrpc: String,
    #[serde(default)]
    pub id: Option<serde_json::Value>,
    pub error: serde_json::Value,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
pub enum JsonRpcMessage {
    Request(JsonRpcRequest),
    Notification(JsonRpcNotification),
    Response(JsonRpcResponse),
    Error(JsonRpcError),
}

impl<'de> serde::Deserialize<'de> for JsonRpcMessage {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let value = serde_json::Value::deserialize(deserializer)?;
        let obj = value
            .as_object()
            .ok_or_else(|| serde::de::Error::custom("expected JSON-RPC object"))?;

        if obj.contains_key("method") {
            if let Some(id) = obj.get("id") {
                if id.is_null() {
                    return Err(serde::de::Error::custom(
                        "JSON-RPC request 'id' must not be null",
                    ));
                }
                let req: JsonRpcRequest =
                    serde_json::from_value(value).map_err(serde::de::Error::custom)?;
                return Ok(Self::Request(req));
            }
            let notif: JsonRpcNotification =
                serde_json::from_value(value).map_err(serde::de::Error::custom)?;
            return Ok(Self::Notification(notif));
        }

        let has_non_null_error = obj.get("error").is_some_and(|v| !v.is_null());
        let has_non_null_result = obj.get("result").is_some_and(|v| !v.is_null());
        if has_non_null_error && has_non_null_result {
            return Err(serde::de::Error::custom(
                "JSON-RPC message cannot contain both non-null 'result' and 'error'",
            ));
        }

        if has_non_null_error {
            let err: JsonRpcError =
                serde_json::from_value(value).map_err(serde::de::Error::custom)?;
            return Ok(Self::Error(err));
        }

        if obj.contains_key("result") {
            let resp: JsonRpcResponse =
                serde_json::from_value(value).map_err(serde::de::Error::custom)?;
            return Ok(Self::Response(resp));
        }

        if obj.contains_key("error") {
            return Err(serde::de::Error::custom(
                "JSON-RPC error envelope cannot have null 'error' without 'result'",
            ));
        }

        Err(serde::de::Error::custom(
            "JSON-RPC message must contain 'method', 'result', or 'error'",
        ))
    }
}

impl JsonRpcMessage {
    /// Returns true when the envelope declares JSON-RPC version "2.0".
    pub fn has_valid_version(&self) -> bool {
        let version = match self {
            Self::Request(m) => &m.jsonrpc,
            Self::Notification(m) => &m.jsonrpc,
            Self::Response(m) => &m.jsonrpc,
            Self::Error(m) => &m.jsonrpc,
        };
        version == JSONRPC_VERSION
    }
}

#[derive(Debug)]
pub enum StdioRunnerError {
    SpawnFailed(std::io::Error),
    ProcessTerminated(String),
    Timeout,
    CommunicationError(String),
}

impl std::fmt::Display for StdioRunnerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::SpawnFailed(err) => write!(f, "Failed to spawn subprocess: {}", err),
            Self::ProcessTerminated(msg) => {
                write!(f, "Subprocess terminated unexpectedly: {}", msg)
            }
            Self::Timeout => write!(f, "Process termination timed out"),
            Self::CommunicationError(msg) => write!(f, "Communication error: {}", msg),
        }
    }
}

impl std::error::Error for StdioRunnerError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::SpawnFailed(err) => Some(err),
            _ => None,
        }
    }
}

impl From<std::io::Error> for StdioRunnerError {
    fn from(err: std::io::Error) -> Self {
        Self::SpawnFailed(err)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpUsage {
    #[serde(
        default,
        alias = "input_tokens",
        deserialize_with = "deserialize_null_default"
    )]
    pub input_tokens: u64,
    #[serde(
        default,
        alias = "output_tokens",
        deserialize_with = "deserialize_null_default"
    )]
    pub output_tokens: u64,
    #[serde(
        default,
        alias = "cached_read_tokens",
        alias = "cache_read_input_tokens",
        alias = "cacheReadInputTokens",
        deserialize_with = "deserialize_null_default"
    )]
    pub cached_read_tokens: u64,
    #[serde(
        default,
        alias = "cached_write_tokens",
        alias = "cache_creation_input_tokens",
        alias = "cacheCreationInputTokens",
        deserialize_with = "deserialize_null_default"
    )]
    pub cached_write_tokens: u64,
    #[serde(
        default,
        alias = "thought_tokens",
        deserialize_with = "deserialize_null_default"
    )]
    pub thought_tokens: u64,
    #[serde(
        default,
        alias = "total_tokens",
        deserialize_with = "deserialize_null_default"
    )]
    pub total_tokens: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpPermissionOption {
    #[serde(default)]
    pub option_id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub kind: String,
}

fn deserialize_null_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    T: Default + Deserialize<'de>,
    D: serde::Deserializer<'de>,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

fn deserialize_scalar_to_string<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: serde::Deserializer<'de>,
{
    match serde_json::Value::deserialize(deserializer)? {
        serde_json::Value::Null => Ok(String::new()),
        serde_json::Value::Bool(b) => Ok(b.to_string()),
        serde_json::Value::Number(n) => Ok(n.to_string()),
        serde_json::Value::String(s) => Ok(s),
        other => Err(serde::de::Error::custom(format!(
            "expected scalar or null, got {other}"
        ))),
    }
}

fn deserialize_config_choices<'de, D>(deserializer: D) -> Result<Vec<AcpConfigChoice>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    let Some(items) = value.as_array() else {
        return Ok(Vec::new());
    };
    let mut choices = Vec::new();
    for item in items {
        if let Some(group_items) = item.get("options").and_then(|v| v.as_array()) {
            for sub in group_items {
                if let Ok(choice) = serde_json::from_value::<AcpConfigChoice>(sub.clone()) {
                    choices.push(choice);
                }
            }
        } else if let Ok(choice) = serde_json::from_value::<AcpConfigChoice>(item.clone()) {
            choices.push(choice);
        }
    }
    Ok(choices)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpModelOption {
    #[serde(alias = "id", alias = "model_id")]
    pub model_id: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpModeOption {
    #[serde(alias = "modeId", alias = "mode_id")]
    pub id: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpConfigChoice {
    #[serde(default, deserialize_with = "deserialize_scalar_to_string")]
    pub value: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpConfigOption {
    #[serde(
        default,
        alias = "configId",
        deserialize_with = "deserialize_null_default"
    )]
    pub id: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub name: String,
    #[serde(default)]
    pub category: Option<String>,
    #[serde(
        default,
        alias = "current_value",
        alias = "value",
        deserialize_with = "deserialize_scalar_to_string"
    )]
    pub current_value: String,
    #[serde(default, deserialize_with = "deserialize_config_choices")]
    pub options: Vec<AcpConfigChoice>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpSlashCommand {
    pub name: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub description: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpPlanEntry {
    pub content: String,
    pub status: String,
    #[serde(default)]
    pub priority: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpSessionCapabilities {
    #[serde(default)]
    pub list: bool,
    #[serde(default)]
    pub load: bool,
    #[serde(default)]
    pub resume: bool,
    #[serde(default)]
    pub fork: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpSessionSummary {
    #[serde(alias = "session_id")]
    pub session_id: String,
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default, alias = "updated_at")]
    pub updated_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AcpSessionInfo {
    pub session_id: String,
    pub current_model_id: Option<String>,
    pub current_mode_id: Option<String>,
    pub available_models: Vec<AcpModelOption>,
    pub available_modes: Vec<AcpModeOption>,
    pub config_options: Vec<AcpConfigOption>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct AcpInitializeResult {
    pub protocol_version: u64,
    pub agent_name: Option<String>,
    pub agent_version: Option<String>,
    pub supports_system_prompt_append: bool,
    #[serde(default)]
    pub supports_image_prompts: bool,
    #[serde(default)]
    pub load_session: bool,
    #[serde(default)]
    pub session_capabilities: AcpSessionCapabilities,
    #[serde(default)]
    pub mcp_capabilities: Option<AcpMcpCapabilities>,
    pub auth_method_ids: Vec<String>,
}

/// Structured events emitted by an ACP v1 agent driver for a session turn.
#[derive(Debug, Clone, PartialEq)]
pub enum DriverEvent {
    UserMessageChunk {
        session_id: String,
        text: String,
    },
    StreamChunk {
        session_id: String,
        text: String,
    },
    ThoughtChunk {
        session_id: String,
        text: String,
    },
    ToolCall {
        session_id: String,
        tool_call_id: String,
        name: String,
        title: String,
        args: serde_json::Value,
        status: String,
        kind: Option<String>,
        claude_tool_name: Option<String>,
        raw_input: Option<serde_json::Value>,
        parent_tool_use_id: Option<String>,
    },
    ToolCallUpdate {
        session_id: String,
        tool_call_id: String,
        name: String,
        title: Option<String>,
        status: String,
        output: String,
        kind: Option<String>,
        claude_tool_name: Option<String>,
        raw_input: Option<serde_json::Value>,
        parent_tool_use_id: Option<String>,
    },
    PlanUpdate {
        session_id: String,
        entries: Vec<AcpPlanEntry>,
    },
    SessionInfoUpdate {
        session_id: String,
        title: String,
    },
    CurrentModeUpdate {
        session_id: String,
        current_mode_id: String,
    },
    CurrentModelUpdate {
        session_id: String,
        model_id: String,
    },
    ConfigOptionUpdate {
        session_id: String,
        config_options: Vec<AcpConfigOption>,
    },
    AvailableCommandsUpdate {
        session_id: String,
        commands: Vec<AcpSlashCommand>,
    },
    UsageUpdate {
        session_id: String,
        used: u64,
        size: u64,
        parent_tool_use_id: Option<String>,
    },
    PermissionRequested {
        request_id: serde_json::Value,
        session_id: String,
        tool_call_id: String,
        tool_name: String,
        title: String,
        args: serde_json::Value,
        kind: Option<String>,
        claude_tool_name: Option<String>,
        options: Vec<AcpPermissionOption>,
    },
    PromptCompleted {
        session_id: String,
        stop_reason: String,
        usage: Option<AcpUsage>,
    },
    Error {
        session_id: Option<String>,
        message: String,
    },
}
