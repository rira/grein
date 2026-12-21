use grein_core::port::dto::SideQuestionContextMode;
use serde::Deserialize;
use serde_json::{json, Value};

use super::super::ports::GreinEngine;
use super::super::types::{EngineError, ImageAttachment, PermissionDecisionPayload};
use super::{parse_params, to_json};

#[derive(Deserialize)]
struct SendTurnParams {
    prompt: String,
    #[serde(default)]
    thread_id: Option<String>,
}

#[derive(Deserialize)]
struct SendThreadTurnParams {
    thread_id: String,
    prompt: String,
    #[serde(default)]
    attachments: Option<Vec<ImageAttachment>>,
}

#[derive(Deserialize)]
struct EditQueuedTurnParams {
    thread_id: String,
    queue_id: String,
    prompt: String,
}

#[derive(Deserialize)]
struct RemoveQueuedTurnParams {
    thread_id: String,
    queue_id: String,
}

#[derive(Deserialize)]
struct ThreadIdParams {
    thread_id: String,
}

#[derive(Deserialize)]
struct SetAgentConfigParams {
    thread_id: String,
    config_id: String,
    value: String,
    #[serde(default)]
    set_default: Option<bool>,
}

#[derive(Deserialize)]
struct ListAgentSessionsParams {
    thread_id: String,
    #[serde(default)]
    cwd: Option<String>,
}

#[derive(Deserialize)]
struct ResumeAgentSessionParams {
    thread_id: String,
    session_id: String,
    #[serde(default)]
    cwd: Option<String>,
    #[serde(default)]
    title: Option<String>,
}

#[derive(Deserialize)]
struct SwitchThreadProviderParams {
    thread_id: String,
    #[serde(default)]
    provider: Option<String>,
    #[serde(default)]
    agent_provider: Option<String>,
}

#[derive(Deserialize)]
struct SetApprovalModeParams {
    #[serde(default)]
    mode: Option<String>,
    #[serde(default)]
    policy: Option<String>,
}

#[derive(Deserialize)]
struct SideQuestionParams {
    #[serde(default)]
    thread_id: Option<String>,
    #[serde(default)]
    question_id: Option<String>,
    prompt: String,
    #[serde(default)]
    context_mode: Option<SideQuestionContextMode>,
    #[serde(default)]
    acp_session_id: Option<String>,
}

#[derive(Deserialize)]
struct CloseSideQuestionParams {
    #[serde(default)]
    thread_id: Option<String>,
    acp_session_id: String,
}

#[derive(Default, Deserialize)]
struct ProviderQuotaParams {
    #[serde(default)]
    thread_id: Option<String>,
}

#[derive(Deserialize)]
struct SubagentTranscriptParams {
    thread_id: String,
    subagent_id: String,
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
    parse_params(params)
}

pub(super) async fn route(
    engine: &dyn GreinEngine,
    method: &str,
    params: &Value,
) -> Result<Option<Value>, EngineError> {
    let value = match method {
        "session.send_turn" => {
            let args: SendTurnParams = parse_params(params)?;
            if let Some(tid) = args.thread_id.as_deref() {
                to_json(&engine.send_turn_for_thread(tid, &args.prompt).await?)?
            } else {
                to_json(&engine.send_turn(&args.prompt).await?)?
            }
        }
        "session.send_thread_turn" => {
            let args: SendThreadTurnParams = parse_params(params)?;
            let attachments = args.attachments.unwrap_or_default();
            if attachments.is_empty() {
                to_json(
                    &engine
                        .send_turn_for_thread(&args.thread_id, &args.prompt)
                        .await?,
                )?
            } else {
                engine
                    .send_turn_with_attachments(&args.thread_id, &args.prompt, &attachments)
                    .await?;
                json!({"ok": true})
            }
        }
        "session.enqueue_thread_turn" => {
            let args: SendThreadTurnParams = parse_params(params)?;
            let attachments = args.attachments.unwrap_or_default();
            to_json(
                &engine
                    .enqueue_thread_turn(&args.thread_id, &args.prompt, &attachments)
                    .await?,
            )?
        }
        "session.edit_queued_turn" => {
            let args: EditQueuedTurnParams = parse_params(params)?;
            engine
                .edit_queued_turn(&args.thread_id, &args.queue_id, &args.prompt)
                .await?;
            json!({"ok": true})
        }
        "session.remove_queued_turn" => {
            let args: RemoveQueuedTurnParams = parse_params(params)?;
            to_json(
                &engine
                    .remove_queued_turn(&args.thread_id, &args.queue_id)
                    .await?,
            )?
        }
        "session.resume_turn_queue" => {
            let args: ThreadIdParams = parse_params(params)?;
            engine.resume_turn_queue(&args.thread_id).await?;
            json!({"ok": true})
        }
        "session.steer_thread_turn" => {
            let args: SendThreadTurnParams = parse_params(params)?;
            let attachments = args.attachments.unwrap_or_default();
            to_json(
                &engine
                    .steer_thread_turn(&args.thread_id, &args.prompt, &attachments)
                    .await?,
            )?
        }
        "session.list_turn_queues" => to_json(&engine.list_turn_queues().await?)?,
        "session.agent_metadata" => to_json(&engine.agent_metadata().await?)?,
        "session.agent_options" => {
            let args: ThreadIdParams = parse_params(params)?;
            to_json(&engine.agent_options(&args.thread_id).await?)?
        }
        "session.set_agent_config" => {
            let args: SetAgentConfigParams = parse_params(params)?;
            to_json(
                &engine
                    .set_agent_config(
                        &args.thread_id,
                        &args.config_id,
                        &args.value,
                        args.set_default.unwrap_or(false),
                    )
                    .await?,
            )?
        }
        "session.list_agent_providers" | "list_agent_providers" => {
            to_json(&engine.list_agent_providers().await?)?
        }
        "session.list_agent_sessions" | "list_agent_sessions" => {
            let args: ListAgentSessionsParams = parse_params(params)?;
            to_json(
                &engine
                    .list_agent_sessions(&args.thread_id, args.cwd.as_deref())
                    .await?,
            )?
        }
        "session.resume_agent_session" | "resume_agent_session" => {
            let args: ResumeAgentSessionParams = parse_params(params)?;
            to_json(
                &engine
                    .resume_agent_session(
                        &args.thread_id,
                        &args.session_id,
                        args.cwd.as_deref(),
                        args.title.as_deref(),
                    )
                    .await?,
            )?
        }
        "session.switch_thread_provider" | "switch_thread_provider" => {
            let args: SwitchThreadProviderParams = parse_params(params)?;
            let provider = args.provider.or(args.agent_provider).ok_or_else(|| {
                EngineError::InvalidParams("missing string param `provider`".to_string())
            })?;
            let resolved = engine
                .switch_thread_provider(&args.thread_id, &provider)
                .await?;
            json!({"provider": resolved})
        }
        "permissions.resolve" => {
            let decision = parse_permission_decision(params)?;
            to_json(&engine.resolve_permission(decision).await?)?
        }
        "policy.set_approval_mode" | "session.set_approval_policy" => {
            let args: SetApprovalModeParams = parse_params(params)?;
            let mode = args.mode.or(args.policy).ok_or_else(|| {
                EngineError::InvalidParams("missing string param `mode`".to_string())
            })?;
            engine.set_tool_approval_policy(&mode).await?;
            json!({"ok": true})
        }
        "session.cancel" => {
            let args: ThreadIdParams = parse_params(params)?;
            engine.cancel_turn(&args.thread_id).await?;
            json!({"cancelled": true})
        }
        "session.side_question" => {
            let args: SideQuestionParams = parse_params(params)?;
            let mode = args.context_mode.unwrap_or(SideQuestionContextMode::Btw);
            to_json(
                &engine
                    .submit_side_question(
                        args.thread_id.as_deref(),
                        args.question_id.as_deref(),
                        &args.prompt,
                        mode,
                        args.acp_session_id.as_deref(),
                    )
                    .await?,
            )?
        }
        "session.close_side_question" => {
            let args: CloseSideQuestionParams = parse_params(params)?;
            engine
                .close_side_question(args.thread_id.as_deref(), &args.acp_session_id)
                .await?;
            json!({"closed": true})
        }
        "session.provider_quota" | "provider_quota" => {
            let args: ProviderQuotaParams = if params.is_null() {
                ProviderQuotaParams::default()
            } else {
                parse_params(params)?
            };
            to_json(&engine.provider_quota(args.thread_id.as_deref()).await?)?
        }
        "session.list_subagents" | "list_subagents" => to_json(&engine.list_subagents().await?)?,
        "session.subagent_transcript" | "subagent_transcript" => {
            let args: SubagentTranscriptParams = parse_params(params)?;
            if args.thread_id.trim().is_empty() || args.subagent_id.trim().is_empty() {
                return Err(EngineError::InvalidParams(
                    "thread_id and subagent_id must not be empty".to_string(),
                ));
            }
            to_json(
                &engine
                    .subagent_transcript(&args.thread_id, &args.subagent_id)
                    .await?,
            )?
        }
        "session.dismiss_subagent" | "dismiss_subagent" => {
            let args: SubagentTranscriptParams = parse_params(params)?;
            if args.thread_id.trim().is_empty() || args.subagent_id.trim().is_empty() {
                return Err(EngineError::InvalidParams(
                    "thread_id and subagent_id must not be empty".to_string(),
                ));
            }
            let dismissed = engine
                .dismiss_subagent(&args.thread_id, &args.subagent_id)
                .await?;
            to_json(&serde_json::json!({ "dismissed": dismissed }))?
        }
        "session.dismiss_terminal_subagents" | "dismiss_terminal_subagents" => {
            let args: ThreadIdParams = parse_params(params)?;
            if args.thread_id.trim().is_empty() {
                return Err(EngineError::InvalidParams(
                    "thread_id must not be empty".to_string(),
                ));
            }
            let dismissed_count = engine.dismiss_terminal_subagents(&args.thread_id).await?;
            to_json(&serde_json::json!({ "dismissed_count": dismissed_count }))?
        }
        _ => return Ok(None),
    };
    Ok(Some(value))
}
