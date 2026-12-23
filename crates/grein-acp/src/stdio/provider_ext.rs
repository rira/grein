use serde_json::Value;

use super::protocol::AcpUsage;

/// Adapter boundary for provider-specific ACP `_meta` extensions (e.g. `_meta.antigravity`, `_meta.claudeCode`).
pub(super) trait AcpProviderExtension: Send + Sync {
    fn supports_system_prompt_append(&self, _initialize_result: &Value) -> bool {
        false
    }

    fn attach_system_prompt_append(&self, _session_new_params: &mut Value, _append: &str) {}

    fn extract_usage_value<'a>(&self, _prompt_result: &'a Value) -> Option<&'a Value> {
        None
    }

    fn extract_tool_name(&self, _params: &Value, _update: &Value) -> Option<String> {
        None
    }

    fn extract_parent_tool_use_id(&self, _params: &Value, _update: &Value) -> Option<String> {
        None
    }
}

pub(super) fn non_empty_str(value: Option<&Value>) -> Option<String> {
    value
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
        .map(str::to_string)
}

pub(super) fn trimmed_non_empty_str(value: Option<&Value>) -> Option<String> {
    value
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn merge_json_object(
    target: &mut serde_json::Map<String, Value>,
    source: &serde_json::Map<String, Value>,
) {
    for (key, value) in source {
        match (target.get_mut(key), value) {
            (Some(Value::Object(existing)), Value::Object(incoming)) => {
                merge_json_object(existing, incoming);
            }
            _ => {
                target.insert(key.clone(), value.clone());
            }
        }
    }
}

pub(super) fn merge_session_meta(
    params: &mut Value,
    extra_meta: &serde_json::Map<String, Value>,
) {
    if extra_meta.is_empty() {
        return;
    }
    let Some(params_obj) = params.as_object_mut() else {
        return;
    };
    let meta = params_obj
        .entry("_meta".to_string())
        .or_insert_with(|| Value::Object(serde_json::Map::new()));
    if !meta.is_object() {
        *meta = Value::Object(serde_json::Map::new());
    }
    if let Some(meta_obj) = meta.as_object_mut() {
        merge_json_object(meta_obj, extra_meta);
    }
}

struct AntigravityProviderExtension;

impl AcpProviderExtension for AntigravityProviderExtension {
    fn supports_system_prompt_append(&self, initialize_result: &Value) -> bool {
        initialize_result
            .pointer("/agentCapabilities/_meta/antigravity/systemPrompt/append")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
    }

    fn attach_system_prompt_append(&self, session_new_params: &mut Value, append: &str) {
        let mut antigravity_meta = serde_json::Map::new();
        antigravity_meta.insert(
            "antigravity".to_string(),
            serde_json::json!({
                "systemPrompt": {
                    "append": append,
                }
            }),
        );
        merge_session_meta(session_new_params, &antigravity_meta);
    }
}

struct ClaudeCodeProviderExtension;

impl AcpProviderExtension for ClaudeCodeProviderExtension {
    fn extract_usage_value<'a>(&self, prompt_result: &'a Value) -> Option<&'a Value> {
        prompt_result
            .pointer("/_meta/claudeCode/usage")
            .filter(|v| !v.is_null())
    }

    fn extract_tool_name(&self, params: &Value, update: &Value) -> Option<String> {
        non_empty_str(update.pointer("/_meta/claudeCode/toolName"))
            .or_else(|| non_empty_str(params.pointer("/_meta/claudeCode/toolName")))
    }

    fn extract_parent_tool_use_id(&self, params: &Value, update: &Value) -> Option<String> {
        [
            update.pointer("/_meta/claudeCode/parentToolUseId"),
            update.pointer("/_meta/claudeCode/parent_tool_use_id"),
            params.pointer("/_meta/claudeCode/parentToolUseId"),
            params.pointer("/_meta/claudeCode/parent_tool_use_id"),
        ]
        .into_iter()
        .find_map(trimmed_non_empty_str)
    }
}

pub(super) struct CompositeProviderExtension {
    extensions: &'static [&'static dyn AcpProviderExtension],
}

impl AcpProviderExtension for CompositeProviderExtension {
    fn supports_system_prompt_append(&self, initialize_result: &Value) -> bool {
        self.extensions
            .iter()
            .any(|ext| ext.supports_system_prompt_append(initialize_result))
    }

    fn attach_system_prompt_append(&self, session_new_params: &mut Value, append: &str) {
        for ext in self.extensions {
            ext.attach_system_prompt_append(session_new_params, append);
        }
    }

    fn extract_usage_value<'a>(&self, prompt_result: &'a Value) -> Option<&'a Value> {
        self.extensions
            .iter()
            .find_map(|ext| ext.extract_usage_value(prompt_result))
    }

    fn extract_tool_name(&self, params: &Value, update: &Value) -> Option<String> {
        self.extensions
            .iter()
            .find_map(|ext| ext.extract_tool_name(params, update))
    }

    fn extract_parent_tool_use_id(&self, params: &Value, update: &Value) -> Option<String> {
        self.extensions
            .iter()
            .find_map(|ext| ext.extract_parent_tool_use_id(params, update))
    }
}

static ANTIGRAVITY_EXTENSION: AntigravityProviderExtension = AntigravityProviderExtension;
static CLAUDE_CODE_EXTENSION: ClaudeCodeProviderExtension = ClaudeCodeProviderExtension;
static DEFAULT_PROVIDER_EXTENSIONS: CompositeProviderExtension = CompositeProviderExtension {
    extensions: &[&ANTIGRAVITY_EXTENSION, &CLAUDE_CODE_EXTENSION],
};

pub(super) fn default_provider_extension() -> &'static dyn AcpProviderExtension {
    &DEFAULT_PROVIDER_EXTENSIONS
}

pub(super) fn extract_prompt_usage(
    ext: &dyn AcpProviderExtension,
    result: &Value,
) -> Option<AcpUsage> {
    result
        .get("usage")
        .filter(|v| !v.is_null())
        .or_else(|| result.pointer("/_meta/usage").filter(|v| !v.is_null()))
        .or_else(|| ext.extract_usage_value(result))
        .and_then(|v| serde_json::from_value::<AcpUsage>(v.clone()).ok())
}
