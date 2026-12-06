use std::path::Path;
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

use grein_core::model::ThreadKind;
use serde::Serialize;
use serde_json::{json, Value};

use super::ports::GreinEngine;
use super::types::{EngineError, ImageAttachment, PermissionDecisionPayload};

static PROCESS_STARTED_AT: OnceLock<String> = OnceLock::new();

fn format_utc_rfc3339(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let sod = secs % 86_400;
    let hour = sod / 3_600;
    let min = (sod % 3_600) / 60;
    let sec = sod % 60;

    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(m <= 2);
    format!("{year:04}-{m:02}-{d:02}T{hour:02}:{min:02}:{sec:02}Z")
}

fn process_started_at() -> &'static str {
    PROCESS_STARTED_AT.get_or_init(|| {
        let secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        format_utc_rfc3339(secs)
    })
}

async fn focus_workspace_route(
    engine: &dyn GreinEngine,
    params: &Value,
) -> Result<Value, EngineError> {
    let raw_cwd = required_str(params, "cwd")?;
    let trimmed = raw_cwd.trim();
    if trimmed.is_empty() {
        return Err(EngineError::InvalidParams(
            "missing string param `cwd`".to_string(),
        ));
    }
    let path = Path::new(trimmed);
    if !path.is_dir() {
        return Err(EngineError::InvalidParams(format!(
            "workspace cwd does not exist or is not a directory: {}",
            path.display()
        )));
    }
    let profile_id = optional_str(params, "profile_id")?;
    let tid = match optional_str(params, "kind")? {
        None => match profile_id {
            Some(_) => {
                engine
                    .focus_or_create_workspace_for_mode_and_profile(
                        path,
                        ThreadKind::Agent,
                        profile_id,
                    )
                    .await?
            }
            None => engine.focus_or_create_workspace_root(path).await?,
        },
        Some(raw_kind) => {
            let kind = match raw_kind.trim().to_ascii_lowercase().as_str() {
                "agent" => ThreadKind::Agent,
                "terminal" => ThreadKind::Terminal,
                other => {
                    return Err(EngineError::InvalidParams(format!(
                        "invalid workspace focus kind `{other}`; expected `agent` or `terminal`"
                    )));
                }
            };
            match profile_id {
                Some(_) => {
                    engine
                        .focus_or_create_workspace_for_mode_and_profile(path, kind, profile_id)
                        .await?
                }
                None => engine.focus_or_create_workspace_for_mode(path, kind).await?,
            }
        }
    };
    Ok(json!({ "thread_id": tid }))
}

pub(super) fn to_json<T: Serialize>(value: &T) -> Result<Value, EngineError> {
    serde_json::to_value(value).map_err(|e| EngineError::Protocol(e.to_string()))
}

fn required_str<'a>(params: &'a Value, key: &str) -> Result<&'a str, EngineError> {
    params
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| EngineError::InvalidParams(format!("missing string param `{key}`")))
}

fn optional_str<'a>(params: &'a Value, key: &str) -> Result<Option<&'a str>, EngineError> {
    match params.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v
            .as_str()
            .map(Some)
            .ok_or_else(|| EngineError::InvalidParams(format!("invalid string param `{key}`"))),
    }
}

fn optional_str_alias<'a>(
    params: &'a Value,
    primary: &str,
    alias: &str,
) -> Result<Option<&'a str>, EngineError> {
    if let Some(val) = optional_str(params, primary)? {
        return Ok(Some(val));
    }
    optional_str(params, alias)
}

fn optional_provider(params: &Value) -> Result<Option<&str>, EngineError> {
    optional_str_alias(params, "agent_provider", "provider")
}

pub(super) fn rpc_error(id: Value, code: i64, message: String) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

async fn route(
    engine: &dyn GreinEngine,
    method: &str,
    params: &Value,
) -> Result<Option<Value>, EngineError> {
    let value = match method {
        "session.ping" => {
            engine.ping().await?;
            json!({
                "pong": true,
                "version": env!("CARGO_PKG_VERSION"),
                "protocol_version": 1u32,
                "pid": std::process::id(),
                "started_at": process_started_at(),
            })
        }
        "session.focus_workspace" | "focus_workspace" => {
            focus_workspace_route(engine, params).await?
        }
        "session.ensure_main_thread" => to_json(&engine.ensure_main_thread().await?)?,
        "session.send_turn" => {
            let prompt = required_str(params, "prompt")?;
            if let Some(tid) = optional_str(params, "thread_id")? {
                to_json(&engine.send_turn_for_thread(tid, prompt).await?)?
            } else {
                to_json(&engine.send_turn(prompt).await?)?
            }
        }
        "session.send_thread_turn" => {
            let thread_id = required_str(params, "thread_id")?;
            let prompt = required_str(params, "prompt")?;
            let attachments: Vec<ImageAttachment> = match params.get("attachments") {
                None | Some(Value::Null) => Vec::new(),
                Some(v) => serde_json::from_value(v.clone())
                    .map_err(|e| EngineError::InvalidParams(format!("invalid `attachments`: {e}")))?,
            };
            if attachments.is_empty() {
                to_json(&engine.send_turn_for_thread(thread_id, prompt).await?)?
            } else {
                engine
                    .send_turn_with_attachments(thread_id, prompt, &attachments)
                    .await?;
                json!({"ok": true})
            }
        }
        "session.fork_thread" => {
            let source = optional_str_alias(params, "parent_node_id", "source_thread_id")?;
            let title = optional_str(params, "title")?;
            let provider = optional_provider(params)?;
            if provider.is_some() {
                to_json(
                    &engine
                        .fork_thread_with_provider(source, title, provider)
                        .await?,
                )?
            } else {
                to_json(&engine.fork_thread_with_title(source, title).await?)?
            }
        }
        "session.create_root_thread" | "session.create_root" => {
            let title = optional_str(params, "title")?;
            let cwd = optional_str(params, "cwd")?;
            let parent_thread_id = optional_str(params, "parent_thread_id")?;
            let provider = optional_provider(params)?;
            let profile_id = optional_str(params, "profile_id")?;
            let kind = optional_str(params, "kind")?;
            if let Some(raw_kind) = kind {
                match raw_kind.trim().to_ascii_lowercase().as_str() {
                    "terminal" => {
                        let rows = parse_opt_u16(params, "rows", 24)?;
                        let cols = parse_opt_u16(params, "cols", 80)?;
                        to_json(
                            &engine
                                .create_terminal(parent_thread_id, title, cwd, rows, cols)
                                .await?,
                        )?
                    }
                    "group" => to_json(
                        &engine
                            .create_group_in_cwd(title, parent_thread_id, cwd)
                            .await?,
                    )?,
                    "agent" => {
                        if parent_thread_id.is_some() {
                            to_json(
                                &engine
                                    .create_agent_thread(title, cwd, parent_thread_id, provider)
                                    .await?,
                            )?
                        } else {
                            to_json(
                                &engine
                                    .create_root_with_profile_and_provider(
                                        title, cwd, profile_id, provider,
                                    )
                                    .await?,
                            )?
                        }
                    }
                    other => {
                        return Err(EngineError::InvalidParams(format!(
                            "invalid thread kind `{other}`; expected `agent`, `terminal`, or `group`"
                        )));
                    }
                }
            } else if parent_thread_id.is_some() {
                to_json(
                    &engine
                        .create_agent_thread(title, cwd, parent_thread_id, provider)
                        .await?,
                )?
            } else if profile_id.is_some() || provider.is_some() {
                to_json(
                    &engine
                        .create_root_with_profile_and_provider(title, cwd, profile_id, provider)
                        .await?,
                )?
            } else {
                to_json(&engine.create_root_thread_in_cwd(title, cwd).await?)?
            }
        }
        "profiles.list" | "session.list_profiles" => to_json(&engine.list_profiles().await?)?,
        "profiles.set_default" | "session.set_default_profile" => {
            let name = optional_str_alias(params, "name", "profile_id")?.ok_or_else(|| {
                EngineError::InvalidParams("missing string param `name`".to_string())
            })?;
            engine.set_default_profile(name).await?;
            json!({"ok": true})
        }
        "session.create_group" | "create_group" => {
            let title = optional_str(params, "title")?;
            let parent_thread_id = optional_str(params, "parent_thread_id")?;
            let cwd = optional_str(params, "cwd")?;
            if cwd.is_some() {
                to_json(&engine.create_group_in_cwd(title, parent_thread_id, cwd).await?)?
            } else {
                to_json(&engine.create_group(title, parent_thread_id).await?)?
            }
        }
        "session.rename_thread" => {
            let thread_id = required_str(params, "thread_id")?;
            let title = required_str(params, "title")?;
            to_json(&engine.rename_thread(thread_id, title).await?)?
        }
        "session.list_threads" => to_json(&engine.list_threads().await?)?,
        "session.get_transcript" => {
            if let Some(tid) = optional_str(params, "thread_id")? {
                to_json(&engine.get_thread_transcript(tid).await?)?
            } else {
                to_json(&engine.get_transcript().await?)?
            }
        }
        "session.merge_thread" => {
            let source_id = required_str(params, "thread_id")?;
            let target_id = optional_str_alias(params, "target_thread_id", "target_id")?;
            let summary = optional_str(params, "summary")?;
            to_json(
                &engine
                    .merge_thread_with_summary(source_id, target_id, summary)
                    .await?,
            )?
        }
        "session.thread_metadata" => to_json(&engine.thread_metadata().await?)?,
        "session.delete_thread" => {
            let thread_id = required_str(params, "thread_id")?;
            let next_active_thread_id = engine.delete_thread(thread_id).await?;
            json!({"next_active_thread_id": next_active_thread_id})
        }
        "session.reset_thread" | "reset_thread" => {
            let thread_id = required_str(params, "thread_id")?;
            engine.reset_thread_session(thread_id).await?;
            json!({"ok": true})
        }
        "session.set_thread_cwd" | "set_thread_cwd" => {
            let thread_id = required_str(params, "thread_id")?;
            let cwd = required_str(params, "cwd")?;
            let resolved = engine.set_thread_cwd(thread_id, cwd).await?;
            json!({"cwd": resolved})
        }
        "session.agent_metadata" => to_json(&engine.agent_metadata().await?)?,
        "session.agent_options" => {
            let thread_id = required_str(params, "thread_id")?;
            to_json(&engine.agent_options(thread_id).await?)?
        }
        "session.set_agent_config" => {
            let thread_id = required_str(params, "thread_id")?;
            let config_id = required_str(params, "config_id")?;
            let value = required_str(params, "value")?;
            let set_default = params
                .get("set_default")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            to_json(
                &engine
                    .set_agent_config(thread_id, config_id, value, set_default)
                    .await?,
            )?
        }
        "session.list_agent_providers" | "list_agent_providers" => {
            to_json(&engine.list_agent_providers().await?)?
        }
        "session.list_agent_sessions" | "list_agent_sessions" => {
            let thread_id = required_str(params, "thread_id")?;
            let cwd = optional_str(params, "cwd")?;
            to_json(&engine.list_agent_sessions(thread_id, cwd).await?)?
        }
        "session.resume_agent_session" | "resume_agent_session" => {
            let thread_id = required_str(params, "thread_id")?;
            let session_id = required_str(params, "session_id")?;
            let cwd = optional_str(params, "cwd")?;
            let title = optional_str(params, "title")?;
            to_json(
                &engine
                    .resume_agent_session(thread_id, session_id, cwd, title)
                    .await?,
            )?
        }
        "session.switch_thread_provider" | "switch_thread_provider" => {
            let thread_id = required_str(params, "thread_id")?;
            let provider = optional_str_alias(params, "provider", "agent_provider")?
                .ok_or_else(|| {
                    EngineError::InvalidParams("missing string param `provider`".to_string())
                })?;
            let resolved = engine.switch_thread_provider(thread_id, provider).await?;
            json!({"provider": resolved})
        }
        "permissions.resolve" => {
            let decision = parse_permission_decision(params)?;
            to_json(&engine.resolve_permission(decision).await?)?
        }
        "policy.set_approval_mode" | "session.set_approval_policy" => {
            let mode = optional_str_alias(params, "mode", "policy")?.ok_or_else(|| {
                EngineError::InvalidParams("missing string param `mode`".to_string())
            })?;
            engine.set_tool_approval_policy(mode).await?;
            json!({"ok": true})
        }
        "session.cancel" => {
            let thread_id = required_str(params, "thread_id")?;
            engine.cancel_turn(thread_id).await?;
            json!({"cancelled": true})
        }
        "session.shell" => {
            let thread_id = required_str(params, "thread_id")?;
            let command = required_str(params, "command")?;
            to_json(&engine.run_shell_command(thread_id, command).await?)?
        }
        "session.create_terminal" | "create_terminal" => {
            let parent_thread_id = optional_str(params, "parent_thread_id")?;
            let title = optional_str(params, "title")?;
            let cwd = optional_str(params, "cwd")?;
            let rows = parse_opt_u16(params, "rows", 24)?;
            let cols = parse_opt_u16(params, "cols", 80)?;
            to_json(
                &engine
                    .create_terminal(parent_thread_id, title, cwd, rows, cols)
                    .await?,
            )?
        }
        "session.pty_write" | "pty_write" => {
            let thread_id = required_str(params, "thread_id")?;
            let bytes_val = params
                .get("bytes")
                .cloned()
                .ok_or_else(|| EngineError::InvalidParams("missing `bytes` param".to_string()))?;
            let bytes: Vec<u8> = serde_json::from_value(bytes_val)
                .map_err(|e| EngineError::InvalidParams(format!("invalid `bytes`: {e}")))?;
            engine.pty_write(thread_id, bytes).await?;
            json!({"ok": true})
        }
        "session.pty_resize" | "pty_resize" => {
            let thread_id = required_str(params, "thread_id")?;
            let rows = parse_req_u16(params, "rows")?;
            let cols = parse_req_u16(params, "cols")?;
            engine.pty_resize(thread_id, rows, cols).await?;
            json!({"ok": true})
        }
        "session.pty_snapshot" | "pty_snapshot" => {
            let thread_id = required_str(params, "thread_id")?;
            let rows = parse_opt_u16(params, "rows", 0)?;
            let cols = parse_opt_u16(params, "cols", 0)?;
            to_json(&engine.pty_snapshot(thread_id, rows, cols).await?)?
        }
        "session.ensure_thread_worktree" | "ensure_thread_worktree" => {
            let thread_id = required_str(params, "thread_id")?;
            let cwd = engine.ensure_thread_worktree(thread_id).await?;
            json!({"cwd": cwd})
        }
        "session.list_worktrees" | "list_worktrees" => to_json(&engine.list_worktrees().await?)?,
        "session.switch_thread_worktree" | "switch_thread_worktree" => {
            let thread_id = required_str(params, "thread_id")?;
            let target_path = optional_str_alias(params, "target_path", "path")?.ok_or_else(|| {
                EngineError::InvalidParams("missing string param `target_path`".to_string())
            })?;
            let cwd = engine
                .switch_thread_worktree(thread_id, target_path)
                .await?;
            json!({"cwd": cwd})
        }
        "session.remove_worktree" | "remove_worktree" => {
            let path = required_str(params, "path")?;
            let force = params
                .get("force")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            engine.remove_worktree(path, force).await?;
            json!({"ok": true})
        }
        "session.worktree_diff_preview" | "worktree_diff_preview" => {
            let path = required_str(params, "path")?;
            let diff = engine.worktree_diff_preview(path).await?;
            json!({"diff": diff})
        }
        "session.prune_worktrees" | "prune_worktrees" => {
            let summary = engine.prune_worktrees().await?;
            json!({"summary": summary})
        }
        "session.pty_scroll" | "pty_scroll" => {
            let thread_id = required_str(params, "thread_id")?;
            let delta = parse_req_isize(params, "delta")?;
            to_json(&engine.pty_scroll(thread_id, delta).await?)?
        }
        "session.pty_restart" | "pty_restart" => {
            let thread_id = required_str(params, "thread_id")?;
            let rows = parse_opt_u16(params, "rows", 24)?;
            let cols = parse_opt_u16(params, "cols", 80)?;
            to_json(&engine.pty_restart(thread_id, rows, cols).await?)?
        }
        "session.list_recent_prompts" | "list_recent_prompts" => {
            let limit = parse_opt_usize(params, "limit", 200)?;
            to_json(&engine.list_recent_user_prompts(limit).await?)?
        }
        "session.list_workspace_files" | "list_workspace_files" => {
            let root = optional_str(params, "root")?;
            to_json(&engine.list_workspace_files(root).await?)?
        }
        _ => return Ok(None),
    };
    Ok(Some(value))
}

fn parse_permission_decision(params: &Value) -> Result<PermissionDecisionPayload, EngineError> {
    if params.get("allow").is_none() {
        if let Some(decision_bool) = params.get("decision").and_then(Value::as_bool) {
            let mut patched = params.clone();
            if let Some(obj) = patched.as_object_mut() {
                obj.insert("allow".to_string(), Value::Bool(decision_bool));
            }
            return serde_json::from_value(patched)
                .map_err(|e| EngineError::InvalidParams(e.to_string()));
        }
    }
    serde_json::from_value(params.clone()).map_err(|e| EngineError::InvalidParams(e.to_string()))
}

fn parse_opt_usize(params: &Value, key: &str, default: usize) -> Result<usize, EngineError> {
    match params.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(v) => v
            .as_u64()
            .and_then(|n| usize::try_from(n).ok())
            .ok_or_else(|| EngineError::InvalidParams(format!("invalid usize param `{key}`"))),
    }
}

fn parse_opt_u16(params: &Value, key: &str, default: u16) -> Result<u16, EngineError> {
    match params.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(v) => v
            .as_u64()
            .and_then(|n| u16::try_from(n).ok())
            .ok_or_else(|| EngineError::InvalidParams(format!("invalid u16 param `{key}`"))),
    }
}

fn parse_req_u16(params: &Value, key: &str) -> Result<u16, EngineError> {
    params
        .get(key)
        .and_then(Value::as_u64)
        .and_then(|n| u16::try_from(n).ok())
        .ok_or_else(|| EngineError::InvalidParams(format!("missing u16 param `{key}`")))
}

fn parse_req_isize(params: &Value, key: &str) -> Result<isize, EngineError> {
    params
        .get(key)
        .and_then(Value::as_i64)
        .and_then(|n| isize::try_from(n).ok())
        .ok_or_else(|| EngineError::InvalidParams(format!("missing isize param `{key}`")))
}

/// Handles one JSON-RPC 2.0 request line and returns the serialized response.
pub async fn dispatch_json_rpc(engine: &dyn GreinEngine, line: &str) -> String {
    let request: Value = match serde_json::from_str(line) {
        Ok(v) => v,
        Err(e) => return rpc_error(Value::Null, -32700, format!("parse error: {e}")).to_string(),
    };
    let id = request.get("id").cloned().unwrap_or(Value::Null);
    let Some(method) = request.get("method").and_then(Value::as_str) else {
        return rpc_error(id, -32600, "invalid request: missing method".to_string()).to_string();
    };
    let params = request.get("params").cloned().unwrap_or_else(|| json!({}));
    let response = match route(engine, method, &params).await {
        Ok(Some(result)) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
        Ok(None) => rpc_error(id, -32601, format!("method not found: {method}")),
        Err(e) => rpc_error(id, e.rpc_code(), e.to_string()),
    };
    response.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::InProcessEngine;

    #[tokio::test]
    async fn optional_string_params_reject_non_string_values_and_allow_null() {
        let temp = tempfile::tempdir().expect("tempdir");
        let engine = InProcessEngine::in_memory().expect("in-memory engine");
        let main = engine.ensure_main_thread().await.expect("ensure main");

        let invalid_cases = [
            ("session.send_turn", json!({"prompt": "hi", "thread_id": 123})),
            ("session.fork_thread", json!({"parent_node_id": 123})),
            ("session.fork_thread", json!({"source_thread_id": true})),
            ("session.get_transcript", json!({"thread_id": 123})),
            (
                "session.merge_thread",
                json!({"thread_id": main.thread_id, "target_thread_id": 123}),
            ),
            (
                "session.merge_thread",
                json!({"thread_id": main.thread_id, "target_id": false}),
            ),
            (
                "session.merge_thread",
                json!({"thread_id": main.thread_id, "summary": 456}),
            ),
            ("session.create_terminal", json!({"parent_thread_id": 123})),
            ("session.create_group", json!({"title": 123})),
            ("session.create_group", json!({"parent_thread_id": 123})),
            ("session.create_terminal", json!({"title": 123})),
            ("session.create_terminal", json!({"cwd": ["not", "str"]})),
            ("session.list_workspace_files", json!({"root": 123})),
            (
                "session.switch_thread_provider",
                json!({"thread_id": main.thread_id, "provider": 123}),
            ),
            (
                "session.switch_thread_worktree",
                json!({"thread_id": main.thread_id, "target_path": 123}),
            ),
            (
                "session.focus_workspace",
                json!({"cwd": temp.path().to_str().unwrap(), "kind": 123}),
            ),
            (
                "session.focus_workspace",
                json!({"cwd": temp.path().to_str().unwrap(), "kind": "invalid_kind"}),
            ),
        ];

        for (method, params) in invalid_cases {
            let req = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}).to_string();
            let resp: Value = serde_json::from_str(&dispatch_json_rpc(&engine, &req).await).expect("json");
            assert_eq!(
                resp["error"]["code"], -32602,
                "{method} with {params} must return -32602 InvalidParams, got: {resp}"
            );
        }

        // Null optional params must still be accepted as None.
        let transcript_null = dispatch_json_rpc(
            &engine,
            r#"{"jsonrpc":"2.0","id":2,"method":"session.get_transcript","params":{"thread_id":null}}"#,
        )
        .await;
        let transcript_val: Value = serde_json::from_str(&transcript_null).expect("json");
        assert!(transcript_val.get("result").is_some(), "expected result: {transcript_val}");

        let _ = temp;
    }

    #[tokio::test]
    async fn create_root_thread_preserves_optional_kind_and_agent_provider_with_profile() {
        let temp = tempfile::tempdir().expect("tempdir");
        let engine = InProcessEngine::in_memory().expect("in-memory engine");

        let term_resp: Value = serde_json::from_str(
            &dispatch_json_rpc(
                &engine,
                &json!({
                    "jsonrpc": "2.0",
                    "id": 10,
                    "method": "session.create_root_thread",
                    "params": {
                        "title": "Term Root",
                        "cwd": temp.path().to_str().unwrap(),
                        "kind": "terminal"
                    }
                })
                .to_string(),
            )
            .await,
        )
        .expect("json");
        assert!(term_resp.get("result").is_some(), "expected terminal result: {term_resp}");
        let created_id = term_resp["result"]["thread_id"]
            .as_str()
            .expect("terminal thread_id")
            .to_string();
        let meta_resp: Value = serde_json::from_str(
            &dispatch_json_rpc(
                &engine,
                r#"{"jsonrpc":"2.0","id":100,"method":"session.thread_metadata","params":{}}"#,
            )
            .await,
        )
        .expect("json");
        let created_meta = meta_resp["result"]
            .as_array()
            .expect("meta array")
            .iter()
            .find(|entry| entry["thread_id"] == created_id)
            .expect("created terminal thread in metadata");
        assert_eq!(created_meta["kind"], "terminal");

        let bad_kind: Value = serde_json::from_str(
            &dispatch_json_rpc(
                &engine,
                r#"{"jsonrpc":"2.0","id":11,"method":"session.create_root_thread","params":{"kind":"bogus"}}"#,
            )
            .await,
        )
        .expect("json");
        assert_eq!(bad_kind["error"]["code"], -32602);

        let unknown_provider: Value = serde_json::from_str(
            &dispatch_json_rpc(
                &engine,
                &json!({
                    "jsonrpc": "2.0",
                    "id": 12,
                    "method": "session.create_root_thread",
                    "params": {
                        "cwd": temp.path().to_str().unwrap(),
                        "profile_id": "default",
                        "agent_provider": "nonexistent-provider"
                    }
                })
                .to_string(),
            )
            .await,
        )
        .expect("json");
        assert_eq!(
            unknown_provider["error"]["code"], -32602,
            "agent_provider must not be dropped when profile_id is also set: {unknown_provider}"
        );
    }

    #[test]
    fn utc_rfc3339_epoch_and_known_timestamp_format_cleanly() {
        assert_eq!(format_utc_rfc3339(0), "1970-01-01T00:00:00Z");
        assert_eq!(format_utc_rfc3339(1_700_000_000), "2023-11-14T22:13:20Z");
    }
}
