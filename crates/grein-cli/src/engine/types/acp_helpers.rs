use grein_acp::{AcpConfigOption, AcpSessionInfo, AgentDriver, AgentDriverError};
use serde_json::Value;

use super::{truncate_chars_with_ellipsis, AgentConfigChoice, AgentConfigOption, EngineError};

pub(in crate::engine) fn extract_subagent_role(args: &Value, title: &str) -> String {
    args.get("Role")
        .or_else(|| args.get("role"))
        .or_else(|| args.get("description"))
        .or_else(|| args.get("name"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| (!title.trim().is_empty()).then_some(title.trim()))
        .unwrap_or("Subagent")
        .to_string()
}

pub(in crate::engine) fn extract_subagent_type(args: &Value) -> String {
    args.get("TypeName")
        .or_else(|| args.get("typeName"))
        .or_else(|| args.get("type_name"))
        .or_else(|| args.get("agent_type"))
        .or_else(|| args.get("subagent_type"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("agent")
        .to_string()
}

fn normalize_single_line(raw: &str) -> String {
    raw.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn find_arg_string(raw_input: Option<&Value>, args: &Value, keys: &[&str]) -> Option<String> {
    let sources = [raw_input.filter(|v| !v.is_null()), Some(args)];
    for src in sources.into_iter().flatten() {
        for key in keys {
            if let Some(raw_val) = src.get(*key).and_then(Value::as_str) {
                let normalized_val = normalize_single_line(raw_val);
                if !normalized_val.is_empty() {
                    return Some(truncate_chars_with_ellipsis(&normalized_val, 80));
                }
            }
        }
    }
    None
}

#[cfg(test)]
pub(in crate::engine) fn extract_tool_call_summary(
    tool_name: &str,
    title: &str,
    args: &Value,
) -> Option<String> {
    extract_tool_call_summary_with_raw_input(tool_name, title, None, args)
}

pub(in crate::engine) fn extract_tool_call_summary_with_raw_input(
    tool_name: &str,
    title: &str,
    raw_input: Option<&Value>,
    args: &Value,
) -> Option<String> {
    const DESCRIPTION_KEYS: &[&str] = &["description", "Description"];
    const PRIMARY_ARG_KEYS: &[&str] = &[
        "CommandLine",
        "command",
        "cmd",
        "Path",
        "path",
        "file_path",
        "TargetFile",
        "SearchPath",
        "pattern",
        "Query",
        "query",
    ];

    if let Some(desc) = find_arg_string(raw_input, args, DESCRIPTION_KEYS) {
        return Some(desc);
    }

    let normalized_title = normalize_single_line(title);
    if !normalized_title.is_empty() && normalized_title != tool_name.trim() {
        return Some(truncate_chars_with_ellipsis(&normalized_title, 80));
    }

    find_arg_string(raw_input, args, PRIMARY_ARG_KEYS)
}

pub(in crate::engine) fn acp_config_option_to_core(opt: &AcpConfigOption) -> AgentConfigOption {
    AgentConfigOption {
        id: opt.id.clone(),
        name: opt.name.clone(),
        category: opt.category.clone(),
        current_value: opt.current_value.clone(),
        options: opt
            .options
            .iter()
            .map(|c| AgentConfigChoice {
                value: c.value.clone(),
                name: c.name.clone(),
                description: c.description.clone(),
            })
            .collect(),
    }
}

pub(in crate::engine) fn normalize_session_config_options(
    info: &AcpSessionInfo,
) -> Vec<AgentConfigOption> {
    let mut out: Vec<AgentConfigOption> = info
        .config_options
        .iter()
        .map(acp_config_option_to_core)
        .collect();

    let has_model = out
        .iter()
        .any(|o| o.id == "model" || o.category.as_deref() == Some("model"));
    if !has_model && !info.available_models.is_empty() {
        out.push(AgentConfigOption {
            id: "model".to_string(),
            name: "Model".to_string(),
            category: Some("model".to_string()),
            current_value: info
                .current_model_id
                .clone()
                .unwrap_or_else(|| info.available_models[0].model_id.clone()),
            options: info
                .available_models
                .iter()
                .map(|m| AgentConfigChoice {
                    value: m.model_id.clone(),
                    name: m.name.clone(),
                    description: m.description.clone(),
                })
                .collect(),
        });
    }

    let has_mode = out
        .iter()
        .any(|o| o.id == "mode" || o.category.as_deref() == Some("mode"));
    if !has_mode && !info.available_modes.is_empty() {
        out.push(AgentConfigOption {
            id: "mode".to_string(),
            name: "Mode".to_string(),
            category: Some("mode".to_string()),
            current_value: info
                .current_mode_id
                .clone()
                .unwrap_or_else(|| info.available_modes[0].id.clone()),
            options: info
                .available_modes
                .iter()
                .map(|m| AgentConfigChoice {
                    value: m.id.clone(),
                    name: m.name.clone(),
                    description: m.description.clone(),
                })
                .collect(),
        });
    }

    out
}

pub(in crate::engine) fn is_model_option(opt: &AgentConfigOption) -> bool {
    opt.category.as_deref() == Some("model") || opt.id == "model"
}

pub(in crate::engine) fn is_mode_option(opt: &AgentConfigOption) -> bool {
    opt.category.as_deref() == Some("mode") || opt.id == "mode"
}

pub(in crate::engine) fn is_effort_key(key: &str) -> bool {
    matches!(
        key.trim().to_ascii_lowercase().as_str(),
        "thought_level" | "thinking" | "effort" | "reasoning" | "reasoning_effort"
    )
}

pub(in crate::engine) fn is_effort_option(opt: &AgentConfigOption) -> bool {
    opt.category.as_deref().is_some_and(is_effort_key) || is_effort_key(&opt.id)
}

fn resolve_option_display_value(opt: &AgentConfigOption) -> Option<String> {
    let raw = opt.current_value.trim();
    if raw.is_empty() {
        return None;
    }
    if let Some(choice) = opt
        .options
        .iter()
        .find(|c| c.value == opt.current_value || c.value.trim() == raw)
    {
        let name = choice.name.trim();
        if !name.is_empty() {
            return Some(name.to_string());
        }
    }
    Some(opt.current_value.clone())
}

pub(in crate::engine) fn extract_model_mode_effort_from_options(
    options: &[AgentConfigOption],
    fallback_model: Option<String>,
    fallback_mode: Option<String>,
    fallback_effort: Option<String>,
) -> (Option<String>, Option<String>, Option<String>) {
    let opt_model = options
        .iter()
        .find(|o| is_model_option(o))
        .and_then(resolve_option_display_value);
    let opt_mode = options
        .iter()
        .find(|o| is_mode_option(o))
        .and_then(resolve_option_display_value);
    let opt_effort = options
        .iter()
        .find(|o| is_effort_option(o))
        .and_then(resolve_option_display_value);
    (
        opt_model.or_else(|| fallback_model.filter(|v| !v.trim().is_empty())),
        opt_mode.or_else(|| fallback_mode.filter(|v| !v.trim().is_empty())),
        opt_effort.or_else(|| fallback_effort.filter(|v| !v.trim().is_empty())),
    )
}

pub(in crate::engine) fn merge_updated_config_options(
    existing: &[AgentConfigOption],
    incoming: Vec<AgentConfigOption>,
    has_legacy_model: bool,
    has_legacy_mode: bool,
) -> (Vec<AgentConfigOption>, bool, bool) {
    let incoming_has_model = incoming.iter().any(is_model_option);
    let incoming_has_mode = incoming.iter().any(is_mode_option);

    let mut merged = existing.to_vec();
    for inc in incoming {
        let match_idx = merged
            .iter()
            .position(|o| !inc.id.is_empty() && o.id == inc.id)
            .or_else(|| {
                if has_legacy_model && is_model_option(&inc) {
                    merged.iter().position(|o| o.id == "model")
                } else if has_legacy_mode && is_mode_option(&inc) {
                    merged.iter().position(|o| o.id == "mode")
                } else {
                    None
                }
            });
        if let Some(idx) = match_idx {
            let slot = &mut merged[idx];
            if !inc.id.is_empty() {
                slot.id = inc.id;
            }
            if !inc.name.trim().is_empty() {
                slot.name = inc.name;
            }
            if inc.category.is_some() {
                slot.category = inc.category;
            }
            slot.current_value = inc.current_value;
            if !inc.options.is_empty() {
                slot.options = inc.options;
            }
        } else {
            merged.push(inc);
        }
    }

    (
        merged,
        has_legacy_model && !incoming_has_model,
        has_legacy_mode && !incoming_has_mode,
    )
}

pub(in crate::engine) fn is_unsupported_method_error(err: &AgentDriverError) -> bool {
    if matches!(err, AgentDriverError::Unsupported(_)) {
        return true;
    }
    let msg = err.to_string().to_ascii_lowercase();
    msg.contains("-32601")
        || msg.contains("method not found")
        || msg.contains("not supported")
        || msg.contains("unsupported")
        || msg.contains("unimplemented")
        || msg.contains("unknown method")
}

pub(in crate::engine) fn format_driver_failure(
    prefix: &str,
    err: &dyn std::fmt::Display,
    driver: &dyn AgentDriver,
) -> String {
    const MAX_STDERR_LINES: usize = 3;
    const MAX_STDERR_CHARS: usize = 300;

    let err_str = err.to_string();
    let mut msg = format!("{prefix}: {err_str}");

    if let Some(status) = driver
        .exit_status()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
    {
        if !err_str.contains(&status) {
            msg.push_str(&format!(" ({status})"));
        }
    }

    let stderr_lines = driver.recent_stderr();
    let tail: Vec<&str> = stderr_lines
        .iter()
        .map(|line| line.trim())
        .filter(|line| !line.is_empty())
        .rev()
        .take(MAX_STDERR_LINES)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    if !tail.is_empty() {
        let joined = tail.join(" | ");
        let snippet = if joined.chars().count() <= MAX_STDERR_CHARS {
            joined
        } else {
            let truncated: String = joined.chars().take(MAX_STDERR_CHARS).collect();
            format!("{truncated}...")
        };
        if !err_str.contains(&snippet) && !tail.iter().all(|line| err_str.contains(line)) {
            msg.push_str("; stderr: ");
            msg.push_str(&snippet);
        }
    }

    msg
}

pub(in crate::engine) fn strip_base64_data_prefix(raw: &str) -> &str {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix("data:") {
        if let Some((meta, payload)) = rest.split_once(',') {
            if meta.to_ascii_lowercase().contains(";base64") {
                return payload;
            }
        }
    }
    trimmed
}

pub(in crate::engine) trait AttachmentPayloadDecoder {
    fn decode(&self, input: &str) -> Result<Vec<u8>, EngineError>;
}

struct Base64AttachmentPayloadDecoder;

impl AttachmentPayloadDecoder for Base64AttachmentPayloadDecoder {
    fn decode(&self, input: &str) -> Result<Vec<u8>, EngineError> {
        use base64::Engine as _;

        let mut cleaned: Vec<u8> = strip_base64_data_prefix(input)
            .bytes()
            .filter(|b| !b.is_ascii_whitespace())
            .collect();
        if cleaned.is_empty() {
            return Err(EngineError::InvalidParams(
                "image attachment base64 payload must not be empty".to_string(),
            ));
        }

        if !cleaned.contains(&b'=') {
            match cleaned.len() % 4 {
                2 => {
                    cleaned.push(b'=');
                    cleaned.push(b'=');
                }
                3 => {
                    cleaned.push(b'=');
                }
                _ => {}
            }
        }

        base64::engine::general_purpose::STANDARD
            .decode(&cleaned)
            .map_err(|err| {
                EngineError::InvalidParams(format!(
                    "invalid base64 payload in image attachment: {err}"
                ))
            })
    }
}

pub(in crate::engine) fn decode_base64(input: &str) -> Result<Vec<u8>, EngineError> {
    Base64AttachmentPayloadDecoder.decode(input)
}

pub(in crate::engine) struct ChronoUtcClock;

impl crate::engine::ports::UtcClockPort for ChronoUtcClock {
    fn now_rfc3339(&self) -> String {
        chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
    }
}

#[cfg(test)]
impl ChronoUtcClock {
    pub(in crate::engine) fn format_unix_secs_rfc3339(secs: u64) -> String {
        i64::try_from(secs)
            .ok()
            .and_then(|s| chrono::DateTime::from_timestamp(s, 0))
            .map(|dt| dt.to_rfc3339_opts(chrono::SecondsFormat::Secs, true))
            .unwrap_or_else(|| "1970-01-01T00:00:00Z".to_string())
    }
}

pub(in crate::engine) fn image_extension_for_mime(mime_type: &str) -> &str {
    let base = mime_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    match base.as_str() {
        "image/png" => "png",
        "image/jpeg" | "image/jpg" => "jpg",
        "image/gif" => "gif",
        "image/webp" => "webp",
        "image/svg+xml" => "svg",
        "image/bmp" => "bmp",
        "image/tiff" => "tiff",
        "image/avif" => "avif",
        _ => "png",
    }
}

pub(in crate::engine) fn driver_err_to_engine(err: AgentDriverError) -> EngineError {
    match err {
        AgentDriverError::Terminated(msg) => EngineError::Transport(msg),
        AgentDriverError::Protocol(msg) => {
            if msg.contains("-32602") {
                EngineError::InvalidParams(msg)
            } else {
                EngineError::Protocol(msg)
            }
        }
        other => {
            let msg = other.to_string();
            if msg.contains("-32602") {
                EngineError::InvalidParams(msg)
            } else {
                EngineError::Transport(msg)
            }
        }
    }
}
